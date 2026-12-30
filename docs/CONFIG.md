# Settings

Every setting Conductor reads. They go in `config.toml` (Prelude, `conductor setup`, writes it for you; see
`config.example.toml`). Secrets (marked 🔑) go in `secrets.toml` beside it, which only you can read; Prelude puts
them there. Every setting can also come from the environment as `CONDUCTOR_` + its name in capitals (handy for Docker), which
wins over the file: `CONDUCTOR_TRIAL_PER_DAY=5`, `CONDUCTOR_SPOTIFY_SYNC=true`, lists comma-separated
(`CONDUCTOR_DISCOVERY=weekly-jams,daily-jams`). Two have their own names: the music folder is `CONDUCTOR_MUSIC`, and
`covers_fetch` is `CONDUCTOR_COVERS`. A variable that's there but blank counts as not set (only a blank
`CONDUCTOR_JAM_LISTEN` says something: no Jam listener). The old `MAESTRO_` names still work.

Paths may use `~`. A setting that isn't there takes the default shown.

## Basics

| Setting | Default | What it does |
|---|---|---|
| `data_dir` | see below | Where the database, the password key and caches live. Keep it on the internal disk, not the music drive. |
| `listen` | "127.0.0.1:4533" | Address for the apps (Subsonic API). 127.0.0.1 is this computer only: without a setting, no other device reaches Conductor. "0.0.0.0:4533" is every device on your network (what `conductor setup` offers a new server, and what the Docker image has). |
| `trusted_proxies` | [] | Reverse proxies that are believed about who they ask for (`X-Forwarded-For`), besides one on this computer: addresses or networks, e.g. ["172.30.0.1"]. Needed when Conductor runs in Docker, where a proxy on the same computer arrives as Docker's gateway: without it every app and guest has that one address, and they share its limits (wrong passwords, a Jam's searches). Name only the proxy's own address, and let nothing but the proxy reach Conductor from it (publish the port as `127.0.0.1:4533:4533`): whoever does can say they're anyone. |
| `libraries` | [] | Music folders. Each one is a library. Environment: `CONDUCTOR_MUSIC`. |
| `read_only` | false | Never write to the music folders: no downloads filed, no trial songs moved or deleted, no covers saved. For running beside another server (a trial run) on the same music. |
| `scan_interval_min` | 15 | Minutes between full scans (0: only at start and on request). |
| `ffmpeg` | (not set) | ffmpeg for transcoding; found on PATH when not set. |
| `transcode_slots` | 0 | How many ffmpegs convert at once as a rule (each uses about a core and 50 MB while it works). When they're all busy, a song waits half a second for one, then starts anyway, up to four times as many (at least 8); past that it waits its turn (up to 30 s). ffmpeg runs at a lower priority than everything else. 0: half the cores, at least 2. |
| `transcode_cache_mb` | 1000 | Converted songs are kept in `<data>/cache/transcode` (played again, and seeking, from there); the least recently used go when it's bigger than this. 0: none are kept (each song is converted again every time it's played, and sent as it's made; its file goes once it's done). A song asked for again while it's being converted (two devices, an app asking twice) follows that conversion rather than starting another. |
| `loudness_analysis` | true | Sound levelling: songs whose files have no ReplayGain tags are measured in the background (ffmpeg at the lowest priority, one song at a time, resting between songs), and the apps get the measured gain as their ReplayGain, so every song plays at the same loudness. Tags in the files always win. About half a second to a few seconds a song, once; a changed file is measured again. Podium shows how far it is. |
| `loudness_threads` | 1 | How many songs are measured at the same time (each uses about a core and 70 MB while it works), and analysed for `audio_analysis`. |
| `audio_analysis` | true | "Sounds like" from the audio itself, without AudioMuse-AI: what each song sounds like (tempo and beat, brightness, timbre, key, dynamics) is worked out in the background from a minute of it, after sound levelling and as gently (ffmpeg and the analysis at the lowest priority, one song at a time, resting between songs). Similar songs (`getSimilarSongs`, song radio), Instant Mix (`getSonicSimilarTracks`, `findSonicPath`) and the mixes then go by how songs sound, blended with which artists go together. AudioMuse-AI, when set up, still comes first. Under a second a song on a desktop, once; a changed file is analysed again. Podium shows how far it is. Off: nothing is analysed or used. |
| `level_conversions` | "off" | Levelling in conversions, for apps that don't level songs themselves (some Subsonic apps, a car stereo, a DLNA bridge): "track" or "album" (the album's gain when the song has one, else its own; the server can't know whether a whole album is played in order). A song converted for such an app (another format, a lower bitrate, from the middle) is turned up or down by the same gain the apps get in `replayGain`, never so far that its peak passes −1 dB (and never up when its peak isn't known), and its copy has no ReplayGain tags of its own. The answer says so: `X-Levelled: track -6.20 dB`. A stream of the file itself is never changed, and the song's `replayGain` isn't either (it's fetched long before a stream, and describes the file). Off by default: an app that levels with `replayGain` would level a levelled song again. |
| `level_conversions_clients` | [] | Which apps get levelled conversions (part of the client name, any case), e.g. ["dsub", "carplay"]. Empty: every app except those that level songs themselves (Encore, Symfonium, Feishin, Recital). Listing an app levels its conversions even if it's one of those (turn its own levelling off then). |
| `backup_keep` | 7 | How many daily backups are kept (0: none are made). `conductor backup` makes one any time. |
| `backup_dir` | (not set) | Where the daily backups go (default: `<data_dir>/backups`). |

## Ensemble (Jam), Chorus and share links

| Setting | Default | What it does |
|---|---|---|
| `jam_listen` | "127.0.0.1:4535" | Address of the Jam guest page (the only thing to put on the internet). Empty string: no Jam listener. |
| `jam_public_url` | (not set) | The guest page's public address (e.g. https://music.example.com:8443). Without it, Jam can't start. |

## Podcasts

| Setting | Default | What it does |
|---|---|---|
| `podcast_dir` | (not set) | Where podcast episodes saved on the server go (default: <data_dir>/podcasts). Not the music folder. |
| `podcast_keep` | 0 | Also keep the newest N episodes of every show saved on the server (0: only the ones asked for). |
| `podcast_clean_days` | 7 | Played episodes saved on the server go after this many days (0: never). One saved after it was played stays until it's played again. |
| `podcast_local` | false | Let podcast feeds, episodes and pictures come from this computer or your own network (off: internet only). |

## Stagehand: songs you don't have, and downloads

| Setting | Default | What it does |
|---|---|---|
| `catalog` | true | Songs you don't have (⬇) in searches, albums and artists (from Deezer). When it isn't set, it's on only if something can get those songs (slskd, YouTube Music, TIDAL or Lidarr): without downloads, nothing shows that can't be played. |
| `catalog_skip_clients` | ["symfonium", "audiomuse"] | Apps that never get ⬇ items (part of the client name, any case). |
| `deezer_url` | "https://api.deezer.com" | Deezer's API address, for the ⬇ catalog, related artists and covers (only changed for a stand-in). |
| `slskd_url` | (not set) | slskd (Soulseek) for downloading songs asked for: its address and API key. |
| `slskd_api_key` | (not set) | slskd (Soulseek) for downloading songs asked for: its address and API key. |
| `slskd_downloads` | (not set) | slskd's finished-downloads folder, as Conductor sees it (path mapping when they run on different systems). Needed for Soulseek: without it, or with another folder, songs are downloaded but don't arrive (Podium's status says so). |
| `slskd_incomplete` | (not set) | slskd's incomplete-downloads folder, as Conductor sees it. With it, a Soulseek download is heard while it arrives (`instant_play`): reading it is enough. |
| `youtube_music` | false | YouTube Music as a place to get songs asked for, through yt-dlp (which must be installed, with ffmpeg). Lossy (Opus or AAC), and quick. Fetched over Conductor's own connection, or through `proxy` when one is set. |
| `ytdlp` | (not set) | yt-dlp, for YouTube Music; found on PATH when not set. |
| `ytdlp_args` | [] | More arguments for every yt-dlp run, e.g. ["--cookies", "/data/youtube-cookies.txt"] when YouTube asks to sign in. |
| `ytdlp_warm` | true | Keep yt-dlp loaded, so each of its runs starts at once instead of loading Python and yt-dlp again (most of a second, twice for each song played at once). Only where yt-dlp is a Python script (pip, pipx, uv, or its one-file zip), on Linux and macOS; elsewhere, or off, every run is a program of its own as before. |
| `instant_play` | true | Hear a song you don't have at once: it plays from YouTube Music (through yt-dlp, so `youtube_music` must be on) while the copy to keep is still being downloaded from wherever `download_order` says. Without YouTube Music (or for a song it doesn't have), a Soulseek download is heard while it arrives, when `slskd_incomplete` is set, or a torrent's file, when Prowlarr and qBittorrent are (`prowlarr_url`), whichever has something to hear first. What was played is kept only in the cache, for an hour or two; with this off, such a song waits until its download has arrived. |
| `prowlarr_url` | (not set) | Torrents as one more place to hear a song from while it's downloaded (`instant_play`), where YouTube Music doesn't have it: Prowlarr's address and API key. It's asked for the song's album; only torrents from public trackers are used. Needs qBittorrent too (`qbittorrent_url`, `qbittorrent_downloads`). |
| `prowlarr_api_key` | (not set) | Torrents as one more place to hear a song from while it's downloaded (`instant_play`), where YouTube Music doesn't have it: Prowlarr's address and API key. It's asked for the song's album; only torrents from public trackers are used. Needs qBittorrent too (`qbittorrent_url`, `qbittorrent_downloads`). |
| `qbittorrent_url` | (not set) | qBittorrent, which fetches the song's file of the torrent Prowlarr found, in order, so it's heard as it arrives: its address, and its sign-in (not needed where qBittorrent lets Conductor's address in without one). The torrents it's given carry the tag "conductor", and go again, with their files, a few minutes after they were last played from; no other torrent is touched. |
| `qbittorrent_username` | (not set) | qBittorrent, which fetches the song's file of the torrent Prowlarr found, in order, so it's heard as it arrives: its address, and its sign-in (not needed where qBittorrent lets Conductor's address in without one). The torrents it's given carry the tag "conductor", and go again, with their files, a few minutes after they were last played from; no other torrent is touched. |
| `qbittorrent_password` | (not set) | qBittorrent, which fetches the song's file of the torrent Prowlarr found, in order, so it's heard as it arrives: its address, and its sign-in (not needed where qBittorrent lets Conductor's address in without one). The torrents it's given carry the tag "conductor", and go again, with their files, a few minutes after they were last played from; no other torrent is touched. |
| `qbittorrent_downloads` | (not set) | The folder those torrents are fetched into, as Conductor sees it (a folder of its own, which Conductor only reads). Nothing in it is kept. |
| `qbittorrent_save_path` | (not set) | The same folder as qBittorrent sees it, when that's another path (default: the same as `qbittorrent_downloads`). |
| `tidal_downloads` | false | TIDAL as a place to get songs asked for, with your own TIDAL account, through tiddl (which must be installed, and signed in: `conductor tidal login`). Finding a song there needs TIDAL's API key (`tidal_client_id`, `tidal_client_secret`). Fetched over Conductor's own connection, or through `proxy` (an HTTP one) when set. |
| `tiddl` | (not set) | tiddl, for TIDAL; found on PATH when not set. |
| `tidal_quality` | "high" | What TIDAL gives: "low" (AAC 96 kbit/s), "normal" (AAC 320 kbit/s), "high" (FLAC, CD quality) or "max" (FLAC, up to 24-bit 192 kHz). |
| `download_order` | ["tidal", "soulseek", "youtube"] | Where a song is looked for first, then next: "tidal", "soulseek", "youtube". Only the ones that are set up are asked; one that isn't named comes after the ones that are. |
| `import_library` | (not set) | The music folder downloads are filed into (a library name; default: the first). |
| `trial_hours` | 24.0 | Songs you play but don't have go on trial: deleted this long after they arrive unless you keep them. |
| `trial_per_day` | 40 | At most this many new trial downloads a day. |
| `upgrades` | true | Look for a better copy of songs it downloaded (the album asked from, FLAC over lossy) when there's nothing else to do, and swap it in (same song id). |

## Downloads through a VPN or proxy

| Setting | Default | What it does |
|---|---|---|
| `vpn` | "none" | Downloads through a VPN (Prelude sets these): "none", "existing" (slskd already runs behind one), "gluetun" (slskd inside a gluetun container Prelude set up) or "proxy" (Conductor's own download traffic through `proxy`). |
| `vpn_check_url` | (not set) | Asked for the public address the downloads use: JSON with "public_ip" or "ip" (and "country"), e.g. gluetun's control server at /v1/publicip/ip. The address itself is never logged or shown. |
| `vpn_check_key` | (not set) | Sent as X-API-Key to vpn_check_url (gluetun's control server). A secret: keep it in secrets.toml. |
| `vpn_ip_url` | "https://ipinfo.io/json" | Where this computer's own public address is asked for, to compare (any JSON answer with "ip"). |
| `downloads_require_vpn` | false | The kill switch: while the VPN check fails, downloads wait (never over the open connection). YouTube Music and TIDAL, which Conductor fetches itself, then go out only through `proxy`: without one they wait too. |
| `vpn_check_secs` | 180 | Seconds between VPN checks. |
| `vpn_port_sync` | false | Keep slskd's Soulseek listen port on the VPN's forwarded port (from gluetun's control server). |
| `proxy` | (not set) | A SOCKS5 or HTTP proxy for Conductor's own download traffic (the ⬇ catalog and its previews, and songs from YouTube Music and TIDAL), e.g. socks5h://user:pass@127.0.0.1:1080. A secret when it has a password: keep it in secrets.toml. |
| `proxy_metadata` | false | Also send cover, lyrics and artist-info fetches through the proxy. |

## Lidarr

| Setting | Default | What it does |
|---|---|---|
| `lidarr_url` | (not set) | Lidarr: albums it wants are fetched from Soulseek (one folder from one user) and handed to it to import. |
| `lidarr_api_key` | (not set) | Lidarr: albums it wants are fetched from Soulseek (one folder from one user) and handed to it to import. |
| `lidarr_downloads` | (not set) | The downloads folder as Lidarr sees it (default: the same as slskd_downloads). |
| `lidarr_interval_min` | 5 | Minutes between looks at Lidarr's wanted list, and how many albums to take each time. |
| `lidarr_albums_per_run` | 20 | Minutes between looks at Lidarr's wanted list, and how many albums to take each time. |
| `lidarr_match_ratio` | 0.8 | Smallest share of an album's track names that must match a folder's file names (0..1). |

## Lyrics, covers and artist info

| Setting | Default | What it does |
|---|---|---|
| `lyrics_online` | true | Lyrics from LRCLIB for songs that have none (no .lrc, nothing in the tags). |
| `lyrics_fetch_all` | true | Songs can be found by their words (search). The lyrics in your files and the ones already looked up are always searched; with this (and `lyrics_online`), the lyrics of every other song are looked up too, one every few seconds in the background, the most played first, so the whole library can be searched by lyrics. |
| `lrclib_url` | "https://lrclib.net" | Lyrics from LRCLIB for songs that have none (no .lrc, nothing in the tags). |
| `covers_fetch` | true | Save a cover.jpg (from iTunes, then Deezer) into album folders that have no picture. Environment: `CONDUCTOR_COVERS`. |
| `itunes_url` | "https://itunes.apple.com" | Save a cover.jpg (from iTunes, then Deezer) into album folders that have no picture. |
| `info_online` | true | Artist biographies and album notes (MusicBrainz → Wikidata → Wikipedia, pictures from the Cover Art Archive): looked up when an app first asks, then kept. `info_lang` is Wikipedia's language code. |
| `tags_online` | true | Suggested fixes for a song's details, looked up at Deezer and MusicBrainz when you ask for them (Fix details). Off: only what Conductor can tell by itself (the file's name, the rest of your library). Environment: `CONDUCTOR_TAGS_ONLINE`. |
| `info_lang` | "en" | Wikipedia's language code for artist biographies and album notes ("en", "ru", "de"…). |
| `wikidata_url` | "https://www.wikidata.org" | Wikidata's address, for artist biographies and album notes (only changed for a stand-in). |
| `wikipedia_url` | "https://{lang}.wikipedia.org" | Wikipedia's address for biographies and notes; "{lang}" is replaced with `info_lang`. |
| `musicbrainz_url` | "https://musicbrainz.org/ws/2" | MusicBrainz's API address, for artist biographies, album notes and concerts (only changed for a stand-in). |
| `coverart_url` | "https://coverartarchive.org" | The Cover Art Archive's address, for pictures with biographies and notes (only changed for a stand-in). |

## Concerts (Marquee)

| Setting | Default | What it does |
|---|---|---|
| `concerts` | true | Concerts near you: Ticketmaster's Discovery API (with the key set in Encore), else MusicBrainz events. |
| `ticketmaster_url` | "https://app.ticketmaster.com/discovery/v2" | Concerts near you: Ticketmaster's Discovery API (with the key set in Encore), else MusicBrainz events. |

## ListenBrainz, Last.fm and Spotify

| Setting | Default | What it does |
|---|---|---|
| `listenbrainz_user` | (not set) | The owner's ListenBrainz name: its weekly playlists made for them become discovery playlists. |
| `listenbrainz_token` | (not set) | The owner's ListenBrainz token: their plays are sent with it until they link their own in Encore. Everyone else links their own (`setListenBrainz`). |
| `listenbrainz_for` | (not set) | Whose plays go to ListenBrainz and who owns the discovery playlists (default: the first admin). |
| `listenbrainz_url` | "https://api.listenbrainz.org" | ListenBrainz's API address (only changed for a self-hosted one). |
| `discovery` | ["weekly-exploration", "weekly-jams", "daily-jams"] | Which ListenBrainz playlists to turn into discovery playlists ([] = none). |
| `lastfm_url` | "https://ws.audioscrobbler.com/2.0" | Last.fm's API address. |
| `lastfm_api_key` | (not set) | A Last.fm API key (last.fm/api/account/create): imports from Last.fm need it, and with `lastfm_secret` everyone can link their Last.fm to scrobble there. |
| `lastfm_secret` | (not set) | The shared secret given with the API key: with it, each user can link their own Last.fm in Encore (`lastfmLinkStart`), and their plays are scrobbled there. Kept in secrets.toml. |
| `spotify_sync` | true | Spotify sync (spotify.py's "songs" mode): your Liked Songs and chosen playlists become playlists here; songs you don't have are asked for. The login and choices come from `import-music-lookup` (spotify/ folder). |
| `spotify_interval_hours` | 6 | Spotify sync (spotify.py's "songs" mode): your Liked Songs and chosen playlists become playlists here; songs you don't have are asked for. The login and choices come from `import-music-lookup` (spotify/ folder). |
| `spotify_check_minutes` | 10 | Between syncs, Spotify is asked this often whether your Liked Songs changed (one small request), and only they are synced when they did. 0: only every `spotify_interval_hours`. |
| `spotify_api_url` | "https://api.spotify.com/v1" | Spotify sync (spotify.py's "songs" mode): your Liked Songs and chosen playlists become playlists here; songs you don't have are asked for. The login and choices come from `import-music-lookup` (spotify/ folder). |
| `spotify_accounts_url` | "https://accounts.spotify.com" | Spotify sync (spotify.py's "songs" mode): your Liked Songs and chosen playlists become playlists here; songs you don't have are asked for. The login and choices come from `import-music-lookup` (spotify/ folder). |
| `spotify_web_url` | "https://open.spotify.com" | Spotify's public pages, read when a playlist or album link is pasted and the server isn't signed in to Spotify (only changed for a stand-in). |
| `apple_music_url` | "https://music.apple.com" | Apple Music's public pages, read when a playlist link is pasted (only changed for a stand-in). |
| `tidal_api_url` | "https://openapi.tidal.com/v2" | TIDAL's API address (only changed for a stand-in). |
| `tidal_auth_url` | "https://auth.tidal.com/v1/oauth2/token" | Where TIDAL's API key is exchanged for access (only changed for a stand-in). |
| `tidal_client_id` | (not set) | TIDAL's API key, needed for TIDAL links: free at developer.tidal.com ("Create new app"). Spotify, Apple Music and Deezer links need no key. |
| `tidal_client_secret` | (not set) | The secret given with TIDAL's API key. Kept in secrets.toml. |
| `tidal_country` | "US" | The country whose TIDAL catalog is read (two letters). |
| `link_sync_hours` | 24 | Hours between updates of the linked playlists set to stay up to date (0: never by themselves; "Update" in the app still works). |

## AudioMuse-AI, Pitch and Metronome

| Setting | Default | What it does |
|---|---|---|
| `audiomuse_url` | (not set) | AudioMuse-AI (optional): sound-alike songs, paths between sounds, Encore's recommendation calls. |
| `audiomuse_token` | (not set) | AudioMuse-AI (optional): sound-alike songs, paths between sounds, Encore's recommendation calls. |
| `songid_url` | (not set) | The song-id service (optional): "What's playing?" against your own library. POST /identify, GET /status. |
| `mixinfo_dir` | (not set) | Automix: the mix analyzer's folder (info.jsonl in, wanted.txt out; paths relative to the music folder). |

## AI (off unless set): Libretto and Interlude

| Setting | Default | What it does |
|---|---|---|
| `ollama_url` | (not set) | Ollama (optional, local AI): lyrics translation and romanization. Off when not set. |
| `translate_model` | "gemma4:e2b-it-qat" | Ollama (optional, local AI): lyrics translation and romanization. Off when not set. |
| `dj_model` | (not set) | Encore's DJ: lines written by the Ollama above (`dj_model`, else `translate_model`) and read by Piper (the dj-voice service: POST /speak). Off unless both are set. |
| `dj_voice_url` | (not set) | Encore's DJ: lines written by the Ollama above (`dj_model`, else `translate_model`) and read by Piper (the dj-voice service: POST /speak). Off unless both are set. |

## Music folders

Each `[[libraries]]` entry is one music folder:

```toml
[[libraries]]
name = "Music"
path = "/srv/music"
sentinel = ".conductor-drive"   # optional: a file that must be there, or the drive counts as not connected
scan_threads = 4                  # optional
```

With the environment alone: `CONDUCTOR_MUSIC=/path/to/music` (one folder; `CONDUCTOR_SENTINEL`,
`CONDUCTOR_SCAN_THREADS`).

## Where data goes

`data_dir` defaults to `~/.local/share/conductor` on Linux and `%ProgramData%\conductor` on Windows (the service),
and `/data` in the Docker image. The settings file is `config.toml` in it unless `--config` or `CONDUCTOR_CONFIG`
says otherwise. When `conductor setup` is given another data folder, the settings go there, and the `config.toml` in the
default folder says where they are (`settings_file = "…/config.toml"`), so `conductor` alone finds them.
