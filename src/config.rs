//! Settings: `config.toml` (path from `--config` or `CONDUCTOR_CONFIG`), then `CONDUCTOR_*` environment variables.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Where the database, the password key and caches live. Keep it on the internal disk, not the music drive.
    pub data_dir: PathBuf,
    /// Address for the apps (Subsonic API).
    pub listen: SocketAddr,
    /// Never write to the music folders: no downloads filed, no trial songs moved or deleted, no covers saved.
    /// For running beside another server (a trial run) on the same music.
    pub read_only: bool,
    /// Music folders. Each one is a library.
    pub libraries: Vec<LibraryConfig>,
    /// Minutes between full scans (0: only at start and on request).
    pub scan_interval_min: u64,
    /// ffmpeg for transcoding; found on PATH when not set.
    pub ffmpeg: Option<PathBuf>,
    /// how many conversions may work at the same time (0: half the cores, at least 2)
    pub transcode_slots: usize,
    /// the most the conversions kept in the cache may take, in MB (0: none are kept, each is sent as it's made)
    pub transcode_cache_mb: u64,
    /// Sound levelling: measure the loudness of songs whose files have no ReplayGain tags, in the background (ffmpeg
    /// at the lowest priority), so the apps can play every song at the same loudness. See src/loudness.rs.
    pub loudness_analysis: bool,
    /// how many songs are measured at the same time (and analysed, for audio_analysis)
    pub loudness_threads: usize,
    /// "Sounds like" from the audio itself: analyse what each song sounds like, in the background (after sound
    /// levelling, as gently), for similar songs and mixes without AudioMuse-AI. See src/audio/.
    pub audio_analysis: bool,
    /// Levelling in conversions, for apps that don't level songs themselves: off, track or album (the album's gain
    /// where the song has one, else its own). See `level_conversions` in src/api/media.rs.
    pub level_conversions: Levelling,
    /// Which apps get levelled conversions (part of the client name, any case). Empty: every app but those that level
    /// songs themselves with `replayGain`.
    pub level_conversions_clients: Vec<String>,
    /// Address of the Jam guest page (the only thing to put on the internet). Empty string: no Jam listener.
    pub jam_listen: String,
    /// The guest page's public address (e.g. https://music.example.com:8443). Without it, Jam can't start.
    pub jam_public_url: Option<String>,
    /// Addresses (or networks, 172.30.0.0/24) of reverse proxies whose X-Forwarded-For is believed, besides one on
    /// this computer. See `is_proxy`.
    pub trusted_proxies: Vec<String>,
    /// Where podcast episodes saved on the server go (default: <data_dir>/podcasts). Not the music folder.
    pub podcast_dir: Option<PathBuf>,
    /// Also keep the newest N episodes of every show saved on the server (0: only the ones asked for).
    pub podcast_keep: i64,
    /// Played episodes saved on the server go after this many days (0: never).
    pub podcast_clean_days: i64,
    /// Let podcast feeds, episodes and pictures come from this computer or your own network (off: internet only).
    pub podcast_local: bool,
    /// Daily backups kept (0: none) and where (default: <data_dir>/backups). See src/backup.rs.
    pub backup_keep: usize,
    pub backup_dir: Option<PathBuf>,
    /// Songs you don't have (⬇) in searches, albums and artists (from Deezer). When it isn't set, it's on only if
    /// something can get those songs (slskd, YouTube Music, TIDAL or Lidarr): without downloads, nothing shows that
    /// can't be played.
    pub catalog: bool,
    /// Apps that never get ⬇ items (part of the client name, any case).
    pub catalog_skip_clients: Vec<String>,
    pub deezer_url: String,
    /// slskd (Soulseek) for downloading songs asked for: its address and API key.
    pub slskd_url: Option<String>,
    pub slskd_api_key: Option<String>,
    /// slskd's finished-downloads folder, as Conductor sees it (path mapping when they run on different systems).
    pub slskd_downloads: Option<PathBuf>,
    /// slskd's incomplete-downloads folder, as Conductor sees it. With it (and `instant_play`), a Soulseek download is
    /// heard while it arrives: a song you don't have plays from what's there of it, not only once it's whole.
    pub slskd_incomplete: Option<PathBuf>,
    /// YouTube Music as a place to get songs asked for, through yt-dlp (which must be installed, with ffmpeg). Lossy
    /// (Opus or AAC), and quick. Fetched over Conductor's own connection, or through `proxy` when one is set.
    pub youtube_music: bool,
    /// yt-dlp, for YouTube Music; found on PATH when not set.
    pub ytdlp: Option<PathBuf>,
    /// More arguments for every yt-dlp run, e.g. ["--cookies", "/data/youtube-cookies.txt"] when YouTube asks to
    /// sign in.
    pub ytdlp_args: Vec<String>,
    /// Keep yt-dlp loaded, so each of its runs starts at once instead of loading Python and yt-dlp again (most of a
    /// second, twice for each song played at once). Only where yt-dlp is a Python script, on Linux and macOS;
    /// elsewhere, or off, every run is a program of its own as before.
    pub ytdlp_warm: bool,
    /// Hear a song you don't have at once: it plays from YouTube Music (through yt-dlp, so `youtube_music` must be
    /// on) while the copy to keep is still being downloaded from wherever `download_order` says. Without YouTube Music
    /// (or for a song it doesn't have), a Soulseek download is heard while it arrives, when `slskd_incomplete` is set,
    /// or a torrent's file, when Prowlarr and qBittorrent are (`prowlarr_url`), whichever has something to hear first.
    /// What was played is kept only in the cache, for an hour or two; with this off, such a song waits until its
    /// download has arrived.
    pub instant_play: bool,
    /// Torrents as one more place to hear a song from while it's downloaded (`instant_play`), where YouTube Music
    /// doesn't have it: Prowlarr's address and API key. It's asked for the song's album; only torrents from public
    /// trackers are used. Needs qBittorrent too (`qbittorrent_url`, `qbittorrent_downloads`).
    pub prowlarr_url: Option<String>,
    pub prowlarr_api_key: Option<String>,
    /// qBittorrent, which fetches the song's file of the torrent Prowlarr found, in order, so it's heard as it
    /// arrives: its address, and its sign-in (not needed where qBittorrent lets Conductor's address in without one).
    /// The torrents it's given carry the tag "conductor", and go again, with their files, a few minutes after they
    /// were last played from; no other torrent is touched.
    pub qbittorrent_url: Option<String>,
    pub qbittorrent_username: Option<String>,
    pub qbittorrent_password: Option<String>,
    /// The folder those torrents are fetched into, as Conductor sees it (a folder of its own, which Conductor only
    /// reads). Nothing in it is kept.
    pub qbittorrent_downloads: Option<PathBuf>,
    /// The same folder as qBittorrent sees it, when that's another path (default: the same as
    /// `qbittorrent_downloads`).
    pub qbittorrent_save_path: Option<String>,
    /// TIDAL as a place to get songs asked for, with your own TIDAL account, through tiddl (which must be installed,
    /// and signed in: `conductor tidal login`). Finding a song there needs TIDAL's API key (`tidal_client_id`,
    /// `tidal_client_secret`). Fetched over Conductor's own connection, or through `proxy` (an HTTP one) when set.
    pub tidal_downloads: bool,
    /// tiddl, for TIDAL; found on PATH when not set.
    pub tiddl: Option<PathBuf>,
    /// What TIDAL gives: "low" (AAC 96 kbit/s), "normal" (AAC 320 kbit/s), "high" (FLAC, CD quality) or "max" (FLAC,
    /// up to 24-bit 192 kHz).
    pub tidal_quality: String,
    /// Where a song is looked for first, then next: "tidal", "soulseek", "youtube". Only the ones that are set up
    /// are asked; one that isn't named comes after the ones that are.
    pub download_order: Vec<String>,
    /// The music folder downloads are filed into (a library name; default: the first).
    pub import_library: Option<String>,
    /// Songs you play but don't have go on trial: deleted this long after they arrive unless you keep them.
    pub trial_hours: f64,
    /// At most this many new trial downloads a day.
    pub trial_per_day: i64,
    /// Lidarr: albums it wants are fetched from Soulseek (one folder from one user) and handed to it to import.
    pub lidarr_url: Option<String>,
    pub lidarr_api_key: Option<String>,
    /// The downloads folder as Lidarr sees it (default: the same as slskd_downloads).
    pub lidarr_downloads: Option<String>,
    /// Minutes between looks at Lidarr's wanted list, and how many albums to take each time.
    pub lidarr_interval_min: u64,
    pub lidarr_albums_per_run: i64,
    /// Smallest share of an album's track names that must match a folder's file names (0..1).
    pub lidarr_match_ratio: f64,
    /// Lyrics from LRCLIB for songs that have none (no .lrc, nothing in the tags).
    pub lyrics_online: bool,
    /// With `lyrics_online`: also look up the lyrics of the songs nobody has opened yet, one every few seconds in
    /// the background, so every song can be found by its words.
    pub lyrics_fetch_all: bool,
    pub lrclib_url: String,
    /// Save a cover.jpg (from iTunes, then Deezer) into album folders that have no picture.
    pub covers_fetch: bool,
    pub itunes_url: String,
    /// AudioMuse-AI (optional): sound-alike songs, paths between sounds, Encore's recommendation calls.
    pub audiomuse_url: Option<String>,
    pub audiomuse_token: Option<String>,
    /// ListenBrainz: plays are sent there (as Navidrome did), and its weekly playlists become discovery playlists.
    pub listenbrainz_user: Option<String>,
    pub listenbrainz_token: Option<String>,
    /// Whose plays go to ListenBrainz and who owns the discovery playlists (default: the first admin).
    pub listenbrainz_for: Option<String>,
    pub listenbrainz_url: String,
    /// Which ListenBrainz playlists to turn into discovery playlists ([] = none).
    pub discovery: Vec<String>,
    /// Spotify sync (spotify.py's "songs" mode): your Liked Songs and chosen playlists become playlists here; songs
    /// you don't have are asked for. The login and choices come from `import-music-lookup` (spotify/ folder).
    pub spotify_sync: bool,
    pub spotify_interval_hours: u64,
    /// Between syncs, Spotify is asked this often whether your Liked Songs changed (one small request), and only they
    /// are synced when they did. 0: only every `spotify_interval_hours`.
    pub spotify_check_minutes: u64,
    pub spotify_api_url: String,
    pub spotify_accounts_url: String,
    /// Playlists and albums brought in by pasting their link (Spotify, Apple Music, Deezer, TIDAL): where each
    /// service's public pages and API are read from (only changed for a stand-in).
    pub spotify_web_url: String,
    pub apple_music_url: String,
    pub tidal_api_url: String,
    pub tidal_auth_url: String,
    /// TIDAL links need TIDAL's own (free) API key: developer.tidal.com, "Create new app".
    pub tidal_client_id: Option<String>,
    pub tidal_client_secret: Option<String>,
    /// The country whose TIDAL catalog is read (two letters).
    pub tidal_country: String,
    /// Hours between updates of the linked playlists set to stay up to date (0: never by themselves).
    pub link_sync_hours: u64,
    /// Ollama (optional, local AI): lyrics translation and romanization. Off when not set.
    pub ollama_url: Option<String>,
    pub translate_model: String,
    /// The song-id service (optional): "What's playing?" against your own library. POST /identify, GET /status.
    pub songid_url: Option<String>,
    /// Encore's DJ: lines written by the Ollama above (`dj_model`, else `translate_model`) and read by Piper (the
    /// dj-voice service: POST /speak). Off unless both are set.
    pub dj_voice_url: Option<String>,
    pub dj_model: Option<String>,
    /// Automix: the mix analyzer's folder (info.jsonl in, wanted.txt out; paths relative to the music folder).
    pub mixinfo_dir: Option<PathBuf>,
    /// Concerts near you: Ticketmaster's Discovery API (with the key set in Encore), else MusicBrainz events.
    pub ticketmaster_url: String,
    pub musicbrainz_url: String,
    pub concerts: bool,
    /// Artist biographies and album notes (MusicBrainz → Wikidata → Wikipedia, pictures from the Cover Art
    /// Archive): looked up when an app first asks, then kept. `info_lang` is Wikipedia's language code.
    pub info_online: bool,
    /// Suggested fixes for a song's details, looked up at Deezer and MusicBrainz when you ask for them (Fix
    /// details). Off: only what Conductor can tell by itself (the file's name, the rest of your library).
    pub tags_online: bool,
    /// Imports from Last.fm (scrobbles and loved songs by username) need an API key (last.fm/api/account/create).
    pub lastfm_url: String,
    pub lastfm_api_key: Option<String>,
    pub lastfm_secret: Option<String>,
    /// Look for a better copy of songs it downloaded (the album asked from, FLAC over lossy) when there's nothing
    /// else to do, and swap it in (same song id).
    pub upgrades: bool,
    pub info_lang: String,
    pub wikidata_url: String,
    /// "{lang}" is replaced with the language
    pub wikipedia_url: String,
    pub coverart_url: String,
    /// Downloads through a VPN (Prelude sets these): "none", "existing" (slskd already runs behind one), "gluetun"
    /// (slskd inside a gluetun container Prelude set up) or "proxy" (Conductor's own download traffic through `proxy`).
    pub vpn: String,
    /// Asked for the public address the downloads use: JSON with "public_ip" or "ip" (and "country"), e.g. gluetun's
    /// control server at /v1/publicip/ip. The address itself is never logged or shown.
    pub vpn_check_url: Option<String>,
    /// Sent as X-API-Key to vpn_check_url (gluetun's control server). A secret: keep it in secrets.toml.
    pub vpn_check_key: Option<String>,
    /// Where this computer's own public address is asked for, to compare (any JSON answer with "ip").
    pub vpn_ip_url: String,
    /// The kill switch: while the VPN check fails, downloads wait (never over the open connection). YouTube Music
    /// and TIDAL, which Conductor fetches itself, then go out only through `proxy`: without one they wait too.
    pub downloads_require_vpn: bool,
    /// Seconds between VPN checks.
    pub vpn_check_secs: u64,
    /// Keep slskd's Soulseek listen port on the VPN's forwarded port (from gluetun's control server).
    pub vpn_port_sync: bool,
    /// A SOCKS5 or HTTP proxy for Conductor's own download traffic (the ⬇ catalog and its previews, and songs from
    /// YouTube Music and TIDAL), e.g. socks5h://user:pass@127.0.0.1:1080. A secret when it has a password: keep it
    /// in secrets.toml.
    pub proxy: Option<String>,
    /// Also send cover, lyrics and artist-info fetches through the proxy.
    pub proxy_metadata: bool,
    /// Where this was read from (None: defaults and the environment only).
    #[serde(skip)]
    pub config_path: Option<PathBuf>,
    #[serde(skip)]
    pub slskd_fast_test: bool,
}

/// `level_conversions`: which gain a levelled conversion applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Levelling {
    Off,
    Track,
    Album,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LibraryConfig {
    pub name: String,
    pub path: PathBuf,
    /// A file that must exist in `path` for the library to count as connected (e.g. `.library-id`).
    /// Without one, the folder counts as connected when it holds anything at all.
    #[serde(default)]
    pub sentinel: Option<String>,
    /// Files read at the same time while scanning (default 2; a spinning USB drive is slower with more).
    #[serde(default)]
    pub scan_threads: Option<usize>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            data_dir: default_data_dir(),
            listen: "127.0.0.1:4533".parse().unwrap(),
            read_only: false,
            libraries: vec![],
            scan_interval_min: 15,
            ffmpeg: None,
            transcode_slots: 0,
            transcode_cache_mb: 1000,
            loudness_analysis: true,
            loudness_threads: 1,
            audio_analysis: true,
            level_conversions: Levelling::Off,
            level_conversions_clients: vec![],
            jam_listen: "127.0.0.1:4535".into(),
            jam_public_url: None,
            trusted_proxies: vec![],
            podcast_dir: None,
            podcast_keep: 0,
            podcast_clean_days: 7,
            podcast_local: false,
            backup_keep: 7,
            backup_dir: None,
            catalog: true,
            catalog_skip_clients: vec!["symfonium".into(), "audiomuse".into()],
            deezer_url: "https://api.deezer.com".into(),
            slskd_url: None,
            slskd_api_key: None,
            slskd_downloads: None,
            slskd_incomplete: None,
            youtube_music: false,
            ytdlp: None,
            ytdlp_args: vec![],
            ytdlp_warm: true,
            instant_play: true,
            prowlarr_url: None,
            prowlarr_api_key: None,
            qbittorrent_url: None,
            qbittorrent_username: None,
            qbittorrent_password: None,
            qbittorrent_downloads: None,
            qbittorrent_save_path: None,
            tidal_downloads: false,
            tiddl: None,
            tidal_quality: "high".into(),
            download_order: vec!["tidal".into(), "soulseek".into(), "youtube".into()],
            import_library: None,
            trial_hours: 24.0,
            trial_per_day: 40,
            lidarr_url: None,
            lidarr_api_key: None,
            lidarr_downloads: None,
            lidarr_interval_min: 5,
            lidarr_albums_per_run: 20,
            lidarr_match_ratio: 0.8,
            lyrics_online: true,
            lyrics_fetch_all: true,
            lrclib_url: "https://lrclib.net".into(),
            covers_fetch: true,
            itunes_url: "https://itunes.apple.com".into(),
            audiomuse_url: None,
            audiomuse_token: None,
            listenbrainz_user: None,
            listenbrainz_token: None,
            listenbrainz_for: None,
            listenbrainz_url: "https://api.listenbrainz.org".into(),
            spotify_sync: true,
            spotify_interval_hours: 6,
            spotify_check_minutes: 10,
            spotify_api_url: "https://api.spotify.com/v1".into(),
            spotify_accounts_url: "https://accounts.spotify.com".into(),
            spotify_web_url: "https://open.spotify.com".into(),
            apple_music_url: "https://music.apple.com".into(),
            tidal_api_url: "https://openapi.tidal.com/v2".into(),
            tidal_auth_url: "https://auth.tidal.com/v1/oauth2/token".into(),
            tidal_client_id: None,
            tidal_client_secret: None,
            tidal_country: "US".into(),
            link_sync_hours: 24,
            discovery: vec!["weekly-exploration".into(), "weekly-jams".into(), "daily-jams".into()],
            ollama_url: None,
            translate_model: "gemma4:e2b-it-qat".into(),
            songid_url: None,
            dj_voice_url: None,
            dj_model: None,
            mixinfo_dir: None,
            ticketmaster_url: "https://app.ticketmaster.com/discovery/v2".into(),
            musicbrainz_url: "https://musicbrainz.org/ws/2".into(),
            concerts: true,
            info_online: true,
            tags_online: true,
            lastfm_url: "https://ws.audioscrobbler.com/2.0".into(),
            lastfm_api_key: None,
            lastfm_secret: None,
            upgrades: true,
            info_lang: "en".into(),
            wikidata_url: "https://www.wikidata.org".into(),
            wikipedia_url: "https://{lang}.wikipedia.org".into(),
            coverart_url: "https://coverartarchive.org".into(),
            vpn: "none".into(),
            vpn_check_url: None,
            vpn_check_key: None,
            vpn_ip_url: "https://ipinfo.io/json".into(),
            downloads_require_vpn: false,
            vpn_check_secs: 180,
            vpn_port_sync: false,
            proxy: None,
            proxy_metadata: false,
            config_path: None,
            slskd_fast_test: false,
        }
    }
}

/// The folder data goes in by default, named `name` ("conductor"; Conductor was called Maestro before).
fn data_dir_named(name: &str) -> PathBuf {
    if cfg!(windows) {
        std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\ProgramData")).join(name)
    } else if let Some(x) = std::env::var_os("XDG_DATA_HOME") {
        PathBuf::from(x).join(name)
    } else if let Some(h) = std::env::var_os("HOME") {
        PathBuf::from(h).join(".local/share").join(name)
    } else {
        PathBuf::from("./data")
    }
}

pub fn default_data_dir() -> PathBuf {
    data_dir_named("conductor")
}

/// Settings that are secrets: kept in secrets.toml (mode 600) beside config.toml, not in config.toml itself.
pub const SECRET_KEYS: &[&str] =
    &["slskd_api_key", "lidarr_api_key", "prowlarr_api_key", "qbittorrent_password", "listenbrainz_token", "lastfm_api_key", "lastfm_secret", "tidal_client_secret", "audiomuse_token", "vpn_check_key", "proxy"];

/// Where the config file is looked for when none is given: config.toml in the data folder (CONDUCTOR_DATA_DIR, else the
/// default).
pub fn default_config_place() -> PathBuf {
    var_os("DATA_DIR").map(PathBuf::from).unwrap_or_else(default_data_dir).join("config.toml")
}

/// The config file used when none is given: the one in `default_config_place`, or the one it points to.
pub fn default_config_path() -> PathBuf {
    follow(default_config_place())
}

/// Is there a config file to use when none is given? (One it points to may be on a drive that isn't connected now:
/// it's there all the same, and nothing starts anew without it.)
pub fn has_default_config() -> bool {
    default_config_place().is_file()
}

/// In a config.toml in the default place: the settings are in this file, in the data folder chosen in setup.
pub const SETTINGS_FILE: &str = "settings_file";

/// The settings file this one points to (`point_to`), else itself.
pub fn follow(path: PathBuf) -> PathBuf {
    let to = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| toml::from_str::<toml::Table>(&t).ok())
        .and_then(|t| t.get(SETTINGS_FILE)?.as_str().map(PathBuf::from));
    to.unwrap_or(path)
}

/// Leave word in `place` that the settings are in `settings`.
pub fn point_to(place: &std::path::Path, settings: &std::path::Path) -> Result<()> {
    if let Some(d) = place.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut t = toml::Table::new();
    t.insert(SETTINGS_FILE.into(), std::path::absolute(settings)?.to_string_lossy().to_string().into());
    let text = format!("# Conductor's settings are in the data folder chosen in `conductor setup`:\n{}", toml::to_string(&t)?);
    write_atomic(place, text.as_bytes()).with_context(|| format!("writing {}", place.display()))
}

/// Write a file only its owner can read (secrets.toml, secret.key, the VPN's keys). It's made that way from the
/// start, under a temporary name beside it, then renamed over the old one: never readable by others, not even for
/// a moment, and never half written. On Windows (no modes) its ACL is set instead, as well as it can be: this
/// account, SYSTEM and administrators only.
pub fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    write_whole(path, bytes, true)
}

/// Write a file whole (config.toml): under a temporary name beside it, then renamed over the old one, so whoever reads
/// it meanwhile (a save from Podium at the same moment, Conductor starting) gets the old file or the new one, never
/// half of one. The old file's permissions (and owner, as root) are kept, and a link is written through, as before.
pub fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let real = match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(path)?,
        _ => path.to_path_buf(),
    };
    match write_whole(&real, bytes, false) {
        Ok(()) => Ok(()),
        // a file that can't be replaced, only written into (one file mounted on its own into a container)
        Err(e) if real.is_file() => std::fs::write(&real, bytes).map_err(|_| e),
        Err(e) => Err(e),
    }
}

fn write_whole(path: &std::path::Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    use std::io::Write;
    // (a name of its own for each write: two at the same moment in one process don't share a temporary file)
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.{}.{n}.tmp", std::process::id()));
    let old = std::fs::metadata(path).ok();
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let res = (|| {
        let mut f = o.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            if private {
                f.set_permissions(std::fs::Permissions::from_mode(0o600))?; // a leftover temporary file had others' modes
            } else if let Some(m) = &old {
                f.set_permissions(m.permissions())?;
                // SAFETY: geteuid has no preconditions and can't fail
                if unsafe { libc::geteuid() } == 0 && m.uid() != 0 {
                    let _ = std::os::unix::fs::fchown(&f, Some(m.uid()), Some(m.gid()));
                }
            }
        }
        #[cfg(windows)]
        if private {
            restrict(&tmp); // before anything is written into it
        }
        #[cfg(not(unix))]
        let _ = &old;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// Windows: the file's inherited access (all local users can read C:\ProgramData) is replaced by this account,
/// SYSTEM and administrators. Best effort: without whoami or icacls the folder's access stays (install.ps1 makes
/// Conductor's data folder private too).
#[cfg(windows)]
fn restrict(path: &std::path::Path) {
    use std::process::Command;
    let me = Command::new("whoami").args(["/user", "/fo", "csv", "/nh"]).output().ok().and_then(|o| current_sid(&String::from_utf8_lossy(&o.stdout)));
    if let Some(sid) = me {
        let _ = Command::new("icacls").arg(path).args(icacls_private(&sid)).output();
    }
}

/// The SID in `whoami /user /fo csv /nh`'s answer ("host\\me","S-1-5-21-…").
#[cfg(any(windows, test))]
fn current_sid(csv: &str) -> Option<String> {
    let sid = csv.lines().next()?.rsplit(',').next()?.trim().trim_matches('"');
    sid.starts_with("S-1-").then(|| sid.to_string())
}

/// icacls' arguments: nothing inherited; full access for `sid`, SYSTEM and administrators (well-known SIDs, so any
/// Windows language works).
#[cfg(any(windows, test))]
fn icacls_private(sid: &str) -> Vec<String> {
    ["/inheritance:r", "/grant:r", "*S-1-5-18:F", "*S-1-5-32-544:F"].iter().map(|s| s.to_string()).chain([format!("*{sid}:F")]).collect()
}

/// A command run as root (`sudo conductor restore …`, `sudo conductor user add …`) on a data folder that belongs to
/// someone else, such as the Linux package's /var/lib/conductor (the conductor user's): what it made there is given
/// to the folder's owner. Left root's, the service running as that user couldn't write its own database (or even
/// open it, with root's -shm file beside it) and didn't start. Not root, or root's own folder: nothing to do.
pub fn give_to_data_owner(cfg: &Config) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions and can't fail
        if unsafe { libc::geteuid() } != 0 {
            return;
        }
        let Ok(dir) = std::fs::metadata(&cfg.data_dir) else { return };
        if dir.uid() == 0 {
            return;
        }
        // "tiddl": the TIDAL sign-in `conductor tidal login` keeps there
        let mut paths: Vec<PathBuf> = ["conductor.db", "conductor.db-wal", "conductor.db-shm", "secret.key", "playlist-images", "avatars", "tiddl"]
            .iter()
            .map(|n| cfg.data_dir.join(n))
            .collect();
        for inside in ["playlist-images", "avatars", "tiddl"] {
            if let Ok(rd) = std::fs::read_dir(cfg.data_dir.join(inside)) {
                paths.extend(rd.flatten().map(|e| e.path()));
            }
        }
        // the settings too, when they're in a folder of the same owner (config.toml in the data folder)
        if let Some(p) = &cfg.config_path
            && p.parent().and_then(|d| std::fs::metadata(d).ok()).is_some_and(|m| m.uid() == dir.uid())
        {
            paths.extend([p.clone(), secrets_path(p)]);
        }
        for p in paths {
            // only what root made: anything else keeps its owner
            if std::fs::symlink_metadata(&p).is_ok_and(|m| m.uid() == 0 && !m.file_type().is_symlink())
                && let Err(e) = std::os::unix::fs::chown(&p, Some(dir.uid()), Some(dir.gid()))
            {
                tracing::warn!("couldn't give {} to the data folder's owner: {e}", p.display());
            }
        }
    }
    #[cfg(not(unix))]
    let _ = cfg;
}

/// secrets.toml beside a config file.
pub fn secrets_path(config: &std::path::Path) -> PathBuf {
    config.with_file_name("secrets.toml")
}

/// Settings from the environment: CONDUCTOR_<name>, or the old MAESTRO_<name> (still read; noted in the log).
pub fn var(name: &str) -> Result<String, std::env::VarError> {
    std::env::var(format!("CONDUCTOR_{name}")).or_else(|e| match std::env::var(format!("{OLD}_{name}")) {
        Ok(v) => {
            old_name(name);
            Ok(v)
        }
        Err(_) => Err(e),
    })
}

pub fn var_os(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(format!("CONDUCTOR_{name}")).or_else(|| {
        let v = std::env::var_os(format!("{OLD}_{name}"));
        if v.is_some() {
            old_name(name);
        }
        v
    })
}

/// Conductor's name before.
const OLD: &str = "MAESTRO";
static OLD_NAMES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn old_name(name: &str) {
    let mut v = OLD_NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if !v.iter().any(|n| n == name) {
        v.push(name.to_string());
    }
}

/// The default data folder under the old name moves to the new one (when the new one isn't there yet and no data
/// folder is set in the environment). Done before settings are looked for, since config.toml is in it.
pub fn move_old_data_dir() {
    if var_os("DATA_DIR").is_some() {
        return;
    }
    let (old_dir, new_dir) = (data_dir_named(&OLD.to_lowercase()), default_data_dir());
    if !new_dir.exists() && old_dir.is_dir() {
        match std::fs::rename(&old_dir, &new_dir) {
            Ok(()) => tracing::info!(from = %old_dir.display(), to = %new_dir.display(), "data folder moved to the new name"),
            Err(e) => tracing::warn!(from = %old_dir.display(), "couldn't move the old data folder ({e}); starting a new one"),
        }
    }
}

/// Moves what an older version left under the old name: the default data folder (when the new one isn't there
/// yet) and the database file in the data folder. Runs before the database is opened.
pub fn move_old_names(cfg: &Config) {
    if cfg.data_dir == default_data_dir() {
        move_old_data_dir();
    }
    let old_db = cfg.data_dir.join(format!("{}.db", OLD.to_lowercase()));
    let new_db = cfg.data_dir.join("conductor.db");
    if old_db.is_file() && !new_db.exists() {
        // the database's journal first and the database itself last: while maestro.db is there, the move isn't
        // finished and is taken up again next time. (Moved the other way round, a stop in between left
        // conductor.db without its -wal, and what was in the -wal was lost.)
        for ext in ["-wal", "-shm", ""] {
            let (a, b) = (PathBuf::from(format!("{}{ext}", old_db.display())), PathBuf::from(format!("{}{ext}", new_db.display())));
            if a.exists() && let Err(e) = std::fs::rename(&a, &b) {
                tracing::warn!("couldn't rename {} ({e}); the database keeps its old name for now", a.display());
                return;
            }
        }
        tracing::info!("database renamed to conductor.db");
    }
}

/// Environment names read one by one in `Config::load` (their own meaning or parsing): the generic reading below
/// leaves them alone. (A test checks every `var("…")` here is listed.)
pub const ENV_EXPLICIT: &[&str] = &[
    "AUDIOMUSE_TOKEN", "AUDIOMUSE_URL", "BACKUP_DIR", "BACKUP_KEEP", "CATALOG", "CONCERTS", "CONFIG", "COVERS", "DATA_DIR",
    "DJ_MODEL", "DJ_VOICE_URL", "FFMPEG", "INFO_LANG", "INFO_ONLINE", "JAM_LISTEN", "JAM_PUBLIC_URL", "LASTFM_API_KEY",
    "LIDARR_API_KEY", "LIDARR_DOWNLOADS", "LIDARR_URL", "LISTEN", "LISTENBRAINZ_TOKEN", "LISTENBRAINZ_USER", "LYRICS_ONLINE",
    "MIXINFO_DIR", "MUSIC", "OLLAMA_URL", "PODCAST_CLEAN_DAYS", "PODCAST_DIR", "PODCAST_KEEP", "PODCAST_LOCAL", "READ_ONLY",
    "SCAN_INTERVAL_MIN", "SCAN_THREADS", "SENTINEL", "SLSKD_API_KEY", "SLSKD_DOWNLOADS", "SLSKD_INCOMPLETE", "SLSKD_URL", "SONGID_URL",
    "TAGS_ONLINE", "TRANSLATE_MODEL", "UPGRADES", "VPN", "VPN_IP_URL",
    // not settings: read elsewhere
    "ADMIN_USER", "ADMIN_PASSWORD", "PASSWORD", "IMPORT_PASSWORD", "ND_PASSWORD_KEY",
];

/// Every other `CONDUCTOR_<NAME>` (or the old `MAESTRO_<NAME>`) as the setting `<name>`: numbers and true/false as
/// such, and a value the setting can't take that way as text, or for a list, comma-separated text. Names that aren't
/// settings are ignored.
fn env_settings() -> Result<Vec<(String, toml::Value)>> {
    let fits = |k: &str, v: &toml::Value| {
        let mut one = toml::Table::new();
        one.insert(k.to_string(), v.clone());
        toml::Value::Table(one).try_into::<Config>().is_ok()
    };
    let mut out: Vec<(String, toml::Value)> = vec![];
    // the old names first, so the new ones win
    for prefix in [format!("{OLD}_"), "CONDUCTOR_".to_string()] {
        for (name, raw) in std::env::vars() {
            let Some(rest) = name.strip_prefix(&prefix) else { continue };
            if raw.trim().is_empty() || ENV_EXPLICIT.contains(&rest) {
                continue;
            }
            if prefix != "CONDUCTOR_" {
                old_name(rest);
            }
            let key = rest.to_lowercase();
            let parsed = toml::from_str::<toml::Table>(&format!("v = {raw}"))
                .ok()
                .and_then(|mut t| t.remove("v"))
                .filter(|v| !matches!(v, toml::Value::Datetime(_)));
            let text = toml::Value::String(raw.clone());
            let list = toml::Value::Array(raw.split(',').map(|x| toml::Value::String(x.trim().to_string())).filter(|x| x.as_str() != Some("")).collect());
            let Some(v) = [parsed, Some(text), Some(list)].into_iter().flatten().find(|v| fits(&key, v)) else {
                bail!("{name}: not a value the setting {key} can take");
            };
            out.retain(|(k, _)| *k != key);
            out.push((key, v));
        }
    }
    Ok(out)
}

impl Config {
    pub fn load(path: Option<PathBuf>) -> Result<Self> {
        let path = path.or_else(|| var_os("CONFIG").map(PathBuf::from)).or_else(|| {
            // an older install's settings are in the old default folder: moved first, so they're found
            move_old_data_dir();
            Some(default_config_place()).filter(|p| p.is_file())
        });
        let path = path.map(follow);
        let mut t: toml::Table = match &path {
            Some(p) => {
                let mut t: toml::Table = toml::from_str(&std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?)
                    .with_context(|| format!("parsing {}", p.display()))?;
                // the secrets beside it (only the keys that are secrets)
                let sp = secrets_path(p);
                if let Ok(text) = std::fs::read_to_string(&sp) {
                    let secrets: toml::Table = toml::from_str(&text).with_context(|| format!("parsing {}", sp.display()))?;
                    for (k, v) in secrets {
                        if SECRET_KEYS.contains(&k.as_str()) {
                            t.insert(k, v);
                        }
                    }
                }
                t
            }
            None => toml::Table::new(),
        };
        // any setting from the environment: CONDUCTOR_<NAME> (wins over the file)
        for (k, v) in env_settings()? {
            t.insert(k, v);
        }
        let mut catalog_set = t.contains_key("catalog");
        let mut c: Config = toml::Value::Table(t).try_into().with_context(|| match &path {
            Some(p) => format!("parsing {}", p.display()),
            None => "reading the settings".into(),
        })?;
        c.config_path = path.clone();
        // empty: as if unset (Prelude's Docker file clears the image's defaults this way, to use config.toml; a compose
        // file passes on the lines of .env nobody filled in). Read as set, they replaced what was saved in Podium.
        let var = |name: &str| var(name).and_then(|v| if v.trim().is_empty() { Err(std::env::VarError::NotPresent) } else { Ok(v) });
        let var_os = |name: &str| var_os(name).filter(|v| !v.is_empty());
        if let Some(v) = var_os("DATA_DIR").filter(|v| !v.is_empty()) {
            c.data_dir = v.into();
        }
        if let Ok(v) = var("LISTEN").map(|v| v.trim().to_string()).and_then(|v| if v.is_empty() { Err(std::env::VarError::NotPresent) } else { Ok(v) }) {
            c.listen = v.parse().context("CONDUCTOR_LISTEN")?;
        }
        if let Some(v) = var_os("MUSIC").filter(|v| !v.is_empty()) {
            // one library from the environment, handy for Docker: CONDUCTOR_MUSIC=/music
            c.libraries = vec![LibraryConfig {
                name: "Music".into(),
                path: v.into(),
                sentinel: var("SENTINEL").ok(),
                scan_threads: var("SCAN_THREADS").ok().and_then(|v| v.parse().ok()),
            }];
        }
        if let Ok(v) = var("SCAN_INTERVAL_MIN") {
            c.scan_interval_min = v.parse().context("CONDUCTOR_SCAN_INTERVAL_MIN")?;
        }
        // (but for this one: empty is "no Jam listener")
        if let Ok(v) = self::var("JAM_LISTEN") {
            c.jam_listen = v;
        }
        if let Ok(v) = var("JAM_PUBLIC_URL") {
            c.jam_public_url = Some(v);
        }
        if let Some(v) = var_os("PODCAST_DIR") {
            c.podcast_dir = Some(v.into());
        }
        if let Ok(v) = var("PODCAST_KEEP") {
            c.podcast_keep = v.parse().context("CONDUCTOR_PODCAST_KEEP")?;
        }
        if let Ok(v) = var("PODCAST_CLEAN_DAYS") {
            c.podcast_clean_days = v.parse().context("CONDUCTOR_PODCAST_CLEAN_DAYS")?;
        }
        if let Ok(v) = var("BACKUP_KEEP") {
            c.backup_keep = v.parse().context("CONDUCTOR_BACKUP_KEEP")?;
        }
        if let Some(v) = var_os("BACKUP_DIR") {
            c.backup_dir = Some(v.into());
        }
        if let Ok(v) = var("PODCAST_LOCAL") {
            c.podcast_local = v == "1" || v == "true";
        }
        if let Ok(v) = var("CATALOG") {
            catalog_set = true;
            c.catalog = v != "0" && v != "false";
        }
        if let Ok(v) = var("SLSKD_URL") {
            c.slskd_url = Some(v);
        }
        if let Ok(v) = var("SLSKD_API_KEY") {
            c.slskd_api_key = Some(v);
        }
        if let Some(v) = var_os("SLSKD_DOWNLOADS") {
            c.slskd_downloads = Some(v.into());
        }
        if let Some(v) = var_os("SLSKD_INCOMPLETE") {
            c.slskd_incomplete = Some(v.into());
        }
        if let Ok(v) = var("LIDARR_URL") {
            c.lidarr_url = Some(v);
        }
        if let Ok(v) = var("LIDARR_API_KEY") {
            c.lidarr_api_key = Some(v);
        }
        if let Ok(v) = var("LIDARR_DOWNLOADS") {
            c.lidarr_downloads = Some(v);
        }
        if let Ok(v) = var("AUDIOMUSE_URL") {
            c.audiomuse_url = Some(v);
        }
        if let Ok(v) = var("AUDIOMUSE_TOKEN") {
            c.audiomuse_token = Some(v);
        }
        if let Ok(v) = var("OLLAMA_URL") {
            c.ollama_url = Some(v).filter(|v| !v.is_empty());
        }
        if let Ok(v) = var("TRANSLATE_MODEL") {
            c.translate_model = v;
        }
        if let Ok(v) = var("SONGID_URL") {
            c.songid_url = Some(v).filter(|v| !v.is_empty());
        }
        if let Ok(v) = var("MIXINFO_DIR") {
            c.mixinfo_dir = Some(PathBuf::from(v)).filter(|v| !v.as_os_str().is_empty());
        }
        if let Ok(v) = var("CONCERTS") {
            c.concerts = v != "0" && v != "false";
        }
        if let Ok(v) = var("INFO_ONLINE") {
            c.info_online = v != "0" && v != "false";
        }
        if let Ok(v) = var("TAGS_ONLINE") {
            c.tags_online = v != "0" && v != "false";
        }
        if let Ok(v) = var("DJ_VOICE_URL") {
            c.dj_voice_url = Some(v).filter(|v| !v.is_empty());
        }
        if let Ok(v) = var("DJ_MODEL") {
            c.dj_model = Some(v).filter(|v| !v.is_empty());
        }
        if let Ok(v) = var("UPGRADES") {
            c.upgrades = v != "0" && v != "false";
        }
        if let Ok(v) = var("VPN") {
            c.vpn = v;
        }
        for (name, slot) in [("VPN_CHECK_URL", &mut c.vpn_check_url), ("VPN_CHECK_KEY", &mut c.vpn_check_key), ("PROXY", &mut c.proxy)] {
            if let Ok(v) = var(name) {
                *slot = Some(v).filter(|v| !v.is_empty());
            }
        }
        if let Ok(v) = var("VPN_IP_URL") {
            c.vpn_ip_url = v;
        }
        for (name, slot) in
            [("DOWNLOADS_REQUIRE_VPN", &mut c.downloads_require_vpn), ("VPN_PORT_SYNC", &mut c.vpn_port_sync), ("PROXY_METADATA", &mut c.proxy_metadata)]
        {
            if let Ok(v) = var(name) {
                *slot = v != "0" && v != "false";
            }
        }
        if let Ok(v) = var("LASTFM_API_KEY") {
            c.lastfm_api_key = Some(v).filter(|v| !v.is_empty());
        }
        if let Ok(v) = var("INFO_LANG") {
            c.info_lang = v;
        }
        if let Ok(v) = var("READ_ONLY") {
            c.read_only = v == "1" || v == "true";
        }
        if let Ok(v) = var("COVERS") {
            c.covers_fetch = v != "0" && v != "false";
        }
        if let Ok(v) = var("LYRICS_ONLINE") {
            c.lyrics_online = v != "0" && v != "false";
        }
        if let Ok(v) = var("LISTENBRAINZ_USER") {
            c.listenbrainz_user = Some(v);
        }
        if let Ok(v) = var("LISTENBRAINZ_TOKEN") {
            c.listenbrainz_token = Some(v);
        }
        if let Some(v) = var_os("FFMPEG") {
            c.ffmpeg = Some(v.into());
        }
        let old = OLD_NAMES.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !old.is_empty() {
            tracing::warn!(
                "settings named {OLD}_* still work but are now CONDUCTOR_*: rename {}",
                old.iter().map(|n| format!("{OLD}_{n}")).collect::<Vec<_>>().join(", ")
            );
        }
        if !catalog_set && c.slskd_url.is_none() && c.lidarr_url.is_none() && !c.youtube_music && !c.tidal_downloads {
            c.catalog = false;
        }
        c.tidal_quality = c.tidal_quality.trim().to_lowercase();
        if !["low", "normal", "high", "max"].contains(&c.tidal_quality.as_str()) {
            bail!("tidal_quality: {:?} isn't one of low, normal, high, max", c.tidal_quality);
        }
        if let Some(x) = c.download_order.iter().find(|x| crate::catalog::sources::Source::parse(x).is_none()) {
            bail!("download_order: {x:?} isn't one of tidal, soulseek, youtube");
        }
        // checked here and not only when the Jam listener starts: an address that isn't one stopped the whole server
        // from starting, and Podium's Settings saved one as fine (it takes what this takes)
        if !c.jam_listen.is_empty() && c.jam_listen.parse::<std::net::SocketAddr>().is_err() {
            bail!("jam_listen: {:?} isn't an address with a port, like 127.0.0.1:4535 (or empty: no Jam listener)", c.jam_listen);
        }
        if let Some(x) = c.trusted_proxies.iter().find(|x| network(x).is_none()) {
            bail!("trusted_proxies: {x:?} isn't an address or a network, like 172.30.0.1 or 172.30.0.0/24 (and never everyone: /0)");
        }
        Ok(c)
    }

    /// Is `ip` a reverse proxy that is believed about who it asks for (X-Forwarded-For, X-Forwarded-Proto)? One on
    /// this computer, or one in `trusted_proxies`. Anyone else could write what they like there.
    pub fn is_proxy(&self, ip: std::net::IpAddr) -> bool {
        let ip = ip.to_canonical();
        ip.is_loopback() || self.trusted_proxies.iter().filter_map(|x| network(x)).any(|(net, bits)| in_network(ip, net, bits))
    }

    /// How many conversions may work at once: the setting, or half the cores (at least 2).
    pub fn transcode_slots(&self) -> usize {
        if self.transcode_slots > 0 {
            // (a huge number is taken as plenty: past this the slots couldn't be made and the server didn't start)
            return self.transcode_slots.min(1024);
        }
        (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2) / 2).max(2)
    }

    pub fn ffmpeg(&self) -> PathBuf {
        self.ffmpeg.clone().unwrap_or_else(|| PathBuf::from(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" }))
    }

    pub fn ytdlp(&self) -> PathBuf {
        self.ytdlp.clone().unwrap_or_else(|| PathBuf::from(if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" }))
    }

    pub fn tiddl(&self) -> PathBuf {
        self.tiddl.clone().unwrap_or_else(|| PathBuf::from(if cfg!(windows) { "tiddl.exe" } else { "tiddl" }))
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.data_dir.join("cache")
    }

    /// Playlists' own pictures. A playlist keeps only its picture's file name, so the pictures stay found when the
    /// data folder moves (the rename from Maestro, a backup restored elsewhere).
    pub fn playlist_images_dir(&self) -> PathBuf {
        self.data_dir.join("playlist-images")
    }

    /// People's own pictures (encore.account): `<user id>_<random>.jpg`, the user keeping only the file's name.
    pub fn avatars_dir(&self) -> PathBuf {
        self.data_dir.join("avatars")
    }

    /// The picture a playlist keeps (`image_path`), in this data folder. Older versions kept the whole path: the
    /// file of that name here, else that path as it was.
    pub fn playlist_image(&self, stored: &str) -> PathBuf {
        let here = self.own_playlist_image(stored);
        if here.as_ref().is_some_and(|p| p.is_file()) || !Path::new(stored).is_absolute() {
            return here.unwrap_or_else(|| self.playlist_images_dir());
        }
        PathBuf::from(stored)
    }

    /// The file of that name in this data folder's pictures (None for no name), the one to remove when the picture
    /// is changed: never a file outside the data folder.
    pub fn own_playlist_image(&self, stored: &str) -> Option<PathBuf> {
        let name = stored.rsplit(['/', '\\']).next().filter(|n| !n.is_empty() && *n != "." && *n != "..")?;
        Some(self.playlist_images_dir().join(name))
    }
}

/// "172.30.0.1" or "172.30.0.0/24" as an address and how many of its bits count. None: neither, or "/0" (everyone).
fn network(s: &str) -> Option<(std::net::IpAddr, u32)> {
    let (ip, bits) = s.trim().split_once('/').map_or((s.trim(), None), |(ip, b)| (ip, Some(b)));
    let ip = ip.parse::<std::net::IpAddr>().ok()?.to_canonical();
    let most = if ip.is_ipv4() { 32 } else { 128 };
    let bits = bits.map_or(Some(most), |b| b.parse().ok())?;
    (1..=most).contains(&bits).then_some((ip, bits))
}

fn in_network(ip: std::net::IpAddr, net: std::net::IpAddr, bits: u32) -> bool {
    use std::net::IpAddr::{V4, V6};
    match (ip, net) {
        (V4(a), V4(b)) => (u32::from(a) ^ u32::from(b)).leading_zeros() >= bits,
        (V6(a), V6(b)) => (u128::from(a) ^ u128::from(b)).leading_zeros() >= bits,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn proxies_are_only_the_ones_named() {
        let cfg = |l: &[&str]| super::Config { trusted_proxies: l.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        let is = |c: &super::Config, ip: &str| c.is_proxy(ip.parse().unwrap());
        let none = cfg(&[]);
        assert!(is(&none, "127.0.0.1") && is(&none, "::1") && is(&none, "::ffff:127.0.0.1"));
        assert!(!is(&none, "172.30.0.1") && !is(&none, "::ffff:172.30.0.1"));
        let c = cfg(&["172.30.0.1", "10.1.2.0/24", "fd00:1::/64"]);
        for yes in ["127.0.0.1", "172.30.0.1", "::ffff:172.30.0.1", "10.1.2.77", "fd00:1::9"] {
            assert!(is(&c, yes), "{yes}");
        }
        for no in ["172.30.0.2", "10.1.3.1", "fd00:2::9", "192.0.2.1"] {
            assert!(!is(&c, no), "{no}");
        }
        for bad in ["", "caddy", "0.0.0.0/0", "::/0", "10.0.0.0/33", "10.0.0.0/x", "172.30.0.1:80"] {
            assert_eq!(super::network(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_huge_number_of_conversion_slots_still_starts() {
        // Semaphore::new panics past ~2^61 permits: that was the server not starting
        let cfg = super::Config { transcode_slots: 1 << 62, ..Default::default() };
        let _ = crate::transcode::Slots::new(cfg.transcode_slots());
        assert_eq!(super::Config { transcode_slots: 3, ..Default::default() }.transcode_slots(), 3);
    }

    #[test]
    fn playlist_pictures_follow_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = super::Config { data_dir: dir.path().join("conductor"), ..Default::default() };
        std::fs::create_dir_all(cfg.playlist_images_dir()).unwrap();
        std::fs::write(cfg.playlist_images_dir().join("p1_ab.jpg"), b"x").unwrap();
        // as stored now: a file name
        assert_eq!(cfg.playlist_image("p1_ab.jpg"), cfg.playlist_images_dir().join("p1_ab.jpg"));
        // as an older version stored it, under the folder's old name
        let old = dir.path().join("maestro").join("playlist-images").join("p1_ab.jpg");
        assert_eq!(cfg.playlist_image(&old.to_string_lossy()), cfg.playlist_images_dir().join("p1_ab.jpg"));
        // an old whole path to a file that isn't here: that path, as before
        let elsewhere = dir.path().join("elsewhere.jpg");
        assert_eq!(cfg.playlist_image(&elsewhere.to_string_lossy()), elsewhere);
        assert_eq!(cfg.own_playlist_image(&elsewhere.to_string_lossy()), Some(cfg.playlist_images_dir().join("elsewhere.jpg")));
        assert_eq!(cfg.own_playlist_image("/x/.."), None);
    }

    use super::*;

    #[test]
    fn private_files_on_windows() {
        let sid = current_sid("\"desktop-1\\me\",\"S-1-5-21-1-2-3-1001\"\r\n").unwrap();
        assert_eq!(sid, "S-1-5-21-1-2-3-1001");
        assert_eq!(current_sid("INFO: no user\r\n"), None);
        assert_eq!(icacls_private(&sid), ["/inheritance:r", "/grant:r", "*S-1-5-18:F", "*S-1-5-32-544:F", "*S-1-5-21-1-2-3-1001:F"]);
    }

    #[test]
    fn private_files() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("secrets.toml");
        std::fs::write(&p, b"old").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        write_private(&p, b"key = 1").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"key = 1");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // a new file (on every system; its mode is checked on Unix)
        write_private(&tmp.path().join("new.key"), b"k").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(tmp.path().join("new.key")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 2, "no temporary file left");
    }

    #[test]
    fn whole_files() {
        // config.toml: replaced whole, keeping its permissions, and through a link to it
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("config.toml");
        std::fs::write(&p, b"old = 1").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o640)).unwrap();
        }
        write_atomic(&p, b"new = 2").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"new = 2");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o640);
            let link = tmp.path().join("linked.toml");
            std::os::unix::fs::symlink(&p, &link).unwrap();
            write_atomic(&link, b"via = 3").unwrap();
            assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link stays a link");
            assert_eq!(std::fs::read(&p).unwrap(), b"via = 3");
            std::fs::remove_file(&link).unwrap();
        }
        write_atomic(&tmp.path().join("fresh.toml"), b"a = 1").unwrap();
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 2, "no temporary file left");
    }

    // one test touches the environment, so they don't race
    #[test]
    fn old_names_still_work() {
        let tmp = std::env::temp_dir().join(format!("conductor-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        // SAFETY: only this test reads or writes these variables
        unsafe {
            std::env::set_var(format!("{OLD}_SCAN_INTERVAL_MIN"), "7");
            std::env::set_var("CONDUCTOR_JAM_LISTEN", "127.0.0.1:1");
            std::env::set_var(format!("{OLD}_JAM_LISTEN"), "127.0.0.1:2");
            std::env::set_var("XDG_DATA_HOME", &tmp);
        }
        let c = Config::load(None).unwrap();
        assert_eq!(c.scan_interval_min, 7, "the old prefix is still read");
        assert_eq!(c.jam_listen, "127.0.0.1:1", "the new one wins");
        assert!(OLD_NAMES.lock().unwrap().contains(&"SCAN_INTERVAL_MIN".to_string()));
        // an older install's data folder and database get the new names
        let old = tmp.join("maestro");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("maestro.db"), b"db").unwrap();
        std::fs::write(old.join("maestro.db-wal"), b"wal").unwrap();
        if cfg!(not(windows)) {
            assert_eq!(c.data_dir, tmp.join("conductor"));
            move_old_names(&c);
            assert!(!old.exists());
            assert_eq!(std::fs::read(c.data_dir.join("conductor.db")).unwrap(), b"db");
            assert!(c.data_dir.join("conductor.db-wal").exists());
            // the -wal can't be moved: the database isn't either (conductor.db would be opened without its -wal,
            // and what's in it lost); next time it's taken up again
            let dir = c.data_dir.clone();
            for f in ["conductor.db", "conductor.db-wal"] {
                std::fs::remove_file(dir.join(f)).unwrap();
            }
            std::fs::write(dir.join("maestro.db"), b"db2").unwrap();
            std::fs::write(dir.join("maestro.db-wal"), b"wal2").unwrap();
            std::fs::create_dir_all(dir.join("conductor.db-wal/in-the-way")).unwrap();
            move_old_names(&c);
            assert!(!dir.join("conductor.db").exists(), "not moved without its -wal");
            assert_eq!(std::fs::read(dir.join("maestro.db-wal")).unwrap(), b"wal2");
            std::fs::remove_dir_all(dir.join("conductor.db-wal")).unwrap();
            move_old_names(&c);
            assert_eq!(std::fs::read(dir.join("conductor.db")).unwrap(), b"db2");
            assert_eq!(std::fs::read(dir.join("conductor.db-wal")).unwrap(), b"wal2");
            assert!(!dir.join("maestro.db").exists());
            // an older install that used the default folder: its settings are found on the first start
            std::fs::remove_dir_all(&dir).unwrap();
            std::fs::create_dir_all(&old).unwrap();
            std::fs::write(old.join("config.toml"), "listen = \"127.0.0.1:4599\"\n").unwrap();
            let c = Config::load(None).unwrap();
            assert_eq!(c.listen.port(), 4599, "the old config.toml was read");
            assert!(dir.join("config.toml").is_file() && !old.exists());
        }
        unsafe {
            std::env::remove_var(format!("{OLD}_SCAN_INTERVAL_MIN"));
            std::env::remove_var("CONDUCTOR_JAM_LISTEN");
            std::env::remove_var(format!("{OLD}_JAM_LISTEN"));
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

#[cfg(test)]
mod docs_tests {
    /// The settings' fields, from this file.
    fn fields() -> Vec<String> {
        let s = include_str!("config.rs").replace("\r\n", "\n"); // a Windows checkout has CRLF
        let body = &s[s.find("pub struct Config {").unwrap()..];
        let body = &body[..body.find("\n}\n").unwrap()];
        body.lines()
            .filter_map(|l| l.trim().strip_prefix("pub ").and_then(|r| r.split_once(':')).map(|(n, _)| n.trim().to_string()))
            .filter(|n| n != "config_path" && n != "slskd_fast_test")
            .collect()
    }

    #[test]
    fn every_setting_is_in_the_reference() {
        let doc = include_str!("../docs/CONFIG.md");
        let missing: Vec<String> = fields().into_iter().filter(|f| !doc.contains(&format!("`{f}`"))).collect();
        assert!(missing.is_empty(), "add these to docs/CONFIG.md: {missing:?}");
    }

    /// Podium shows the reference's defaults: `listen` there said 0.0.0.0, and "Default" cut every other device off.
    #[test]
    fn the_reference_has_the_real_defaults() {
        use super::Config;
        // (not the data folder: it comes from the environment, which another test changes meanwhile)
        let shown = |c: &Config| format!("{:?}", Config { data_dir: "data".into(), ..c.clone() });
        let real = shown(&Config::default());
        let mut wrong = vec![];
        for row in include_str!("../docs/CONFIG.md").lines().filter_map(|l| l.strip_prefix("| `")) {
            let cells: Vec<&str> = row.splitn(3, " | ").collect();
            // ("(not set)" and "see below" aren't values)
            let Some(Ok(t)) = cells.get(1).map(|d| toml::from_str::<toml::Table>(&format!("{} = {d}", cells[0].trim_end_matches('`')))) else { continue };
            match toml::Value::Table(t).try_into::<Config>() {
                Ok(c) if shown(&c) == real => {}
                _ => wrong.push(cells[..2].join(" = ")),
            }
        }
        assert!(wrong.is_empty(), "not the defaults: {wrong:?}");
    }

    #[test]
    fn every_environment_name_read_here_is_listed() {
        let s = include_str!("config.rs");
        let mut missing = vec![];
        for (i, _) in s.match_indices("var(\"").chain(s.match_indices("var_os(\"")) {
            if s[..i].ends_with("env::") || s[..i].ends_with('_') && !s[..i].ends_with("var_") {
                continue; // std::env::var: not a CONDUCTOR_ name
            }
            let rest = &s[i..];
            let name = &rest[rest.find('"').unwrap() + 1..];
            let name = &name[..name.find('"').unwrap()];
            if name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') && !super::ENV_EXPLICIT.contains(&name) {
                missing.push(name.to_string());
            }
        }
        assert!(missing.is_empty(), "add these to ENV_EXPLICIT: {missing:?}");
    }
}
