# Everything Conductor does

The detailed list. The [README](../README.md) has the short version.

- **Library**: scans music folders (FLAC, MP3, Opus, Ogg, M4A/AAC, WAV, AIFF, APE, WavPack, WMA, DSF, …; a file with the
  wrong ending is read as what it is), reads tags
  (title, artists, album artist, track/disc, year, genres — every genre tag, split at `;` `/` `,` as Navidrome
  does — MusicBrainz ids; Cyrillic ID3 text that an old tagger wrote as Windows-1251, or as UTF-8, but marked
  Latin-1 is read as it was meant; of several artists each tagged by itself all are shown and found, and the song is
  listed with the first's), and gives each song, album and artist an
  id that stays the same across scans, also when its file is renamed, moved to another folder or replaced by another
  kind of file: a scan that finds one song gone and exactly one like it new takes them for the same song, so its
  hearts, plays and playlists stay. The same goes for music copied to another folder once the settings point there;
  songs of a folder taken out of the settings aren't listed until it's back. One album per album artist + album
  name; albums and artists are spelt as most of their songs spell them. Unchanged files are skipped, so a rescan
  takes milliseconds. Folders that hold deleted files or old versions are left out: `.Trash`, `.Trash-1000`, `.Trashes`,
  `$RECYCLE.BIN`, a NAS's `#recycle`, `@Recycle` and `.recycle`, Syncthing's `.stversions`, Resilio's `.sync`,
  `.dropbox.cache` and snapshots (`.snapshots`, `.snapshot`, `#snapshot`); the log of each scan names those it left
  out. Any other folder is read, one that starts with a dot too.
- **Drive guard**: a music folder that's gone, empty, or missing its sentinel file counts as *not connected*.
  Then nothing is scanned or marked missing, browsing keeps working from the database, and streams answer at once
  with "the music drive isn't connected". A scan that would suddenly lose more than half the songs leaves them alone,
  until an admin says in Podium (Status, Music folders) that they were deleted. Songs in a folder that can't be read stay.
  A file the drive gives an error for keeps what's known of it, and is read at the next scan.
  The server rescans as soon as the folder is back.
- **Subsonic API** (`/rest/<method>`, JSON and XML, GET and form POST): `ping`, `getLicense`,
  `getOpenSubsonicExtensions`, `getMusicFolders` (each music folder; `musicFolderId`, once or more, keeps `getArtists`,
  `getIndexes`, `getAlbumList(2)`, `getRandomSongs`, `getSongsByGenre`, `getGenres`, `getStarred(2)` and `search2/3`
  to those folders, and a folder that isn't there is "not found"), `getArtists`, `getIndexes`, `getArtist`, `getAlbum`, `getSong`,
  `getMusicDirectory`, `getAlbumList(2)` (all list types), `getRandomSongs`, `getSongsByGenre`, `getGenres`,
  `search2/3`, `getStarred(2)`, `star`, `unstar`, `setRating`, `scrobble`, `reportPlayback`, `getNowPlaying` (with `positionMs` from apps that report it),
  `getTopSongs`, `getSimilarSongs(2)` (AudioMuse's sound-alikes, then the artist's songs in turns with those of the
  artists that go with it, closest first, then the genre), `getArtistInfo(2)` (Wikipedia biography through MusicBrainz and
  Wikidata, pictures and similar artists from Deezer), `getAlbumInfo(2)` (Wikipedia notes, Cover Art Archive
  pictures; both looked up once when first asked, then kept; `info_online`, `info_lang`),
  playlists (all; an admin may list another user's with `getPlaylists?username=`), play queue, `getUser`, `tokenInfo` (whose API key it is), internet radio (all), `getScanStatus`, `startScan`, `stream`
  (direct with HTTP Range, or transcoded to mp3/opus/ogg/aac with `maxBitRate`, `format`, `timeOffset`),
  `download` (a song's file; an album's or artist's files as a zip, made as it's sent), `getCoverArt` (folder images, then embedded; resized and cached,
  made again once a scan finds the picture changed), `getLyrics`, `getLyricsBySongId`
  (`.lrc` files next to the song (UTF-8, UTF-16, western or cyrillic Windows; `[offset:]` counts), embedded lyrics, else
  **LRCLIB** online, remembered; synced when timed).
- **Search that forgives** (`search2/3`, so every app; the guest pages of Ensemble and Chorus; Recital): names are
  compared lower case, without accents or punctuation ("beyonce" finds Beyoncé, "acdc" AC/DC, "dont" Don't), a
  misspelt word is corrected against the words of your library ("beatls", "bohemain rapsody"), a word too many is
  let go ("bohemian rhapsody by queen"), and the best match comes first (a whole word, the title, an exact title,
  what you play most). Filters narrow it: `artist:` `album:` `title:` `genre:` `year:1990-1999` (or `year:90s`),
  alone or with words. The names are kept in memory and read again when the library changes.
- **Songs by their lyrics** (`encore.search`): `searchLyrics` gives the songs that have the words, each with the line
  where, misspelt or half remembered; `lyrics:` in any app's search does the same, and a search that matches no
  song's name gives the songs that sing it. The lyrics are the ones in your files and the ones looked up online,
  kept as text with a full-text index; with `lyrics_fetch_all` (on unless you turn it off, and only with
  `lyrics_online`) the lyrics of every other song are looked up from LRCLIB in the background, one every 3 seconds,
  the most played first.
- **Covers into album folders**: every 6 hours, album folders (`Albums/Artist/Album`, holding just that album) with no
  picture get a `cover.jpg` from iTunes, then Deezer; nothing is ever overwritten (`covers_fetch`).
- **Works with web apps** served from another address (Feishin's web version, Airsonic-refix…): the Subsonic API
  answers them (CORS, as Navidrome does; the admin page doesn't). In Feishin, add Conductor as "OpenSubsonic".
- **Sounds like, without AI**: which artists go with which is worked out from the library itself, so song radio,
  `getSimilarSongs` and similar artists are good without AudioMuse-AI or any online service: the artists played in
  the same sittings, related artists from online info (when on), the same genres and genres sharing a word ("Russian
  Rock" and "Rock"), the script of names and titles (Cyrillic with Cyrillic…), and the era. Kept for ten minutes and
  after each scan; ~10-20 ms an answer. Songs you've hearted or played come first.
- **Sounds like, from the audio itself** (`audio_analysis`, no AudioMuse-AI needed): every song is analysed once in
  the background, after sound levelling and as gently (a minute from its middle, decoded by ffmpeg at the lowest
  priority and worked out in Conductor at the lowest priority, one song at a time with a rest after each, never during
  a scan, played songs first). 53 numbers a song: tempo and how clear the beat is, how percussive, the spectrum's
  brightness, spread, rolloff and flatness, zero crossings, level and dynamics, a chroma profile (the key, roughly) and
  MFCCs (the timbre). Songs are compared by their numbers as z-scores across the library, weighed; each song's nearest
  are worked out once and kept. `getSonicSimilarTracks` (Instant Mix) and `findSonicPath` answer from it, mostly the
  sound; `getSimilarSongs` (song radio) blends the sound with which artists go together; the mixes (Daily Mix, Discover
  Weekly…) use it for "sounds like". One of each song, not too many by one artist. Kept in its own table, so a rescan
  keeps it; a changed file is analysed again; after a restart it goes on where it stopped. Progress in Podium.
- **Conversions** (ffmpeg, for apps asking for mp3 / opus / ogg / aac or a lower bitrate): written to a cache while
  the app is sent them, so each takes ffmpeg a second or two whatever the app's speed; played again (and seeking) from
  the cache (`transcode_cache_mb`, least recently used out first; a changed file is converted again). `transcode_slots`
  at once as a rule, a short wait, then up to four times as many; ffmpeg at a lower priority than everything else.
  Ogg Vorbis and Opus are made in stereo (Vorbis at 44.1 kHz, 48-480 kbps), so every song converts at any bitrate.
- **Sound levelling**: every song plays at the same loudness, also the ones without ReplayGain tags (most from
  Soulseek). Those are measured in the background (ffmpeg's EBU R128 loudness and true peak, at the lowest priority,
  one song at a time, about half a second to a few seconds a song, once) and the apps get the result in OpenSubsonic's
  `replayGain` (track gain against −18 LUFS, album gain from the album's songs weighted by length, peaks); tags in
  the file always win. Encore, Symfonium, Feishin and Recital level with it; so does a share link's page. A changed
  file is measured again, a rescan keeps what was measured. Progress in Podium (`loudness_analysis`,
  `loudness_threads`).
- **Levelling in conversions** (`level_conversions`: off, track or album), for apps that can't level songs themselves:
  a song converted for one is turned up or down by its ReplayGain (the tags', else measured), capped by its peak so
  nothing passes −1 dB, and sent without ReplayGain tags of its own; the answer says what was done (`X-Levelled`).
  Levelled and unlevelled copies are cached apart. Apps that level themselves (Encore, Symfonium, Feishin, Recital)
  are left alone unless listed in `level_conversions_clients`; a stream of the file itself is never changed, nor the
  song's `replayGain` (an app fetches that long before it streams, and may stream the file itself). Podcast episodes
  aren't levelled (nothing measured).
- **Big libraries**: measured with 100,000 songs (`cargo run --release --example bench_library -- DIR 100000` makes
  one in seconds): first scan ~10 s, a rescan ~1 s, ~75 MB of memory; lists and albums in ~1-25 ms; an app fetching
  the whole library 500 songs at a time ~10 s in all (stable paging, nothing skipped or repeated).
- **Login**: Subsonic token (`t` + `s`), password (`p`, also `enc:`), and OpenSubsonic API keys (`apiKey`).
  Passwords are stored encrypted with a key in `secret.key` beside the database, never in it. Wrong passwords are
  limited per user per address (30 every 15 minutes from apps, 10 on the admin page), apart for each device that has
  signed in before; a device with the password from before a change isn't counted. A changed password ends that
  person's other sign-ins (Podium, the playlist calls of older Encores), not their API keys: those are listed and
  removed one by one, in Podium, with `conductor apikeys NAME [remove ID|all]`, or by an app (`getApiKeys`,
  `deleteApiKey`).
- **Users** (`getUser`, `getUsers`, `createUser`, `updateUser`, `deleteUser`, `changePassword`, `getAvatar`): admins
  manage users from any app or Podium; everyone can change their own password, with the current one (`currentPassword`,
  or `p` from apps that sign in with it); the last admin can't be removed or demoted. Two kinds of user, admins and
  everyone else; `getAvatar` draws a simple picture per user.
- **A library per account** (`encore.library`): an account shares the server's library (as every account did, and
  every account made before 1.11 still does) or has its own, which lists only the songs it added: by a heart, a
  rating of 4 or 5, a hearted album, a playlist of its own, a song it asked for, or `addToLibrary`. One set of files:
  nothing is copied, and a song can be in as many libraries as want it. Lists, search-everything, genres, mixes,
  radio and smart playlists give the account's library; a search with words finds the rest of the server too, marked
  `inLibrary: false`, and `library=server` lists all of it, so anything on the server can be found, played and added.
  A song fetched only for accounts with their own library is theirs, not part of the shared library; when nobody has
  it any more, Podium › Users lists it to delete or add to the shared library. `createUser` / `updateUser` take
  `ownLibrary`; `conductor user add NAME --own-library`; Podium chooses it when adding a user and changes it later
  (keeping everything the account sees, or only its hearts and playlists).
- **Shares** (`getShares`, `createShare`, `updateShare`, `deleteShare`): a link to songs, albums or playlists that
  anyone can play without an account, on the Jam listener at `jam_public_url`. The songs are fixed when the share is
  made; visitors get them by their place in the list, never an id, rate-limited per address; expiry and visit counts.
- **Backups**: `conductor backup [FILE]`, `conductor restore FILE [--force]`, and one a day in `<data>/backups` (the
  newest `backup_keep`, 7, kept). One private zip: a consistent copy of the database, `secret.key`, `config.toml`
  and `secrets.toml`, the playlist pictures and people's pictures. Restoring refuses while Conductor runs or over an
  existing library without `--force` (then it's moved aside, never deleted).
- **Smart playlists** in Navidrome's rule format (`all`/`any`, is, contains, gt/lt, inTheRange, inTheLast,
  before/after, inPlaylist…; sort, order, limit). They refill themselves when read (at most once a minute) and
  can't be edited by hand (`readonly`). `inPlaylist` only sees your own playlists and public ones.
- **Navidrome stand-in** for what Encore 1.7.9 uses from Navidrome's own API: `POST /auth/login`,
  `/api/playlist` (smart rules), `/api/playlist/{id}/image` (playlist pictures, served as `pl-<id>_…` covers).
- **Encore's own calls** (advertised as `encore.*` OpenSubsonic extensions, same answers as music-lookup gave):
  devices and remote control (`deviceHello/State/List/Command/Poll/Bye`, long-polls), sync between devices
  (`syncGet/syncSet`, newest wins, kept in the database), signing in from your phone (`pairStart/Poll/Approve`;
  at most 5 codes waiting from one address),
  listening stats (`getListeningStats`: week / month / year / all, local time), the year / month in review
  (`getListeningReview`: top fives, genres, first song, longest streak, peak hour, discoveries) and real folders
  (`getFolder`).
- **Live updates** (`encore.events`): one event stream per app (`eventStream`, server-sent events) says at once
  what changed for its account (its devices and the commands sent to them, its Jam, its synced settings, its
  playlists) and what everyone sees (now playing, the library scan), so Encore needn't long-poll or ask on a timer.
  Resumes with `Last-Event-ID` (or says "resync"), a keep-alive every 20 s for proxies, at most 20 streams per
  account, and an app that doesn't read is dropped instead of buffered.
- **What was asked for, from any app** (`encore.requests`): `getRequests` lists the songs asked for and Lidarr's
  albums as Podium shows them (who asked and why: a heart, a playlist, a trial, a mix, a ListenBrainz discovery,
  Lidarr; searching, queued, downloading with its progress, done, not found, failed or set aside; when; on trial or
  kept), a page at a time and by state; an admin sees everything, anyone else only what they asked for. Admins also
  retry, cancel, set aside / bring back, search Soulseek their own way and pick a file (`retryRequest`,
  `cancelRequest`, `setRequestAside`, `searchRequestFiles`, `pickRequestFile`), the same as Podium does.
- **A song that wasn't found, settled by hand** (`encore.requests` version 2): besides searching Soulseek and
  picking a file, "I already have it" (`matchRequest`) says which song in the library is the one asked for: it's
  hearted and put in the playlists it was asked for, and nothing is downloaded. An admin settles it for everyone who
  asked; anyone else only for themselves. An admin can also send a file of their own (`uploadRequestFile`): it's
  checked, tagged as what was asked for, filed like a download and in the library at once. Both also in Podium's
  "Pick by hand", and they need no slskd.
- **Your picture and your name** (`encore.account`): each account chooses a picture (`setAvatar`, JPEG, PNG or
  WebP; kept as a 512×512 square, without the photo's EXIF, so no location) and a name to show (`setProfile`).
  `getUser` / `getUsers` say both (`displayName`, `avatar`), `getAvatar` sends the picture at the size asked for,
  and every app hears `profile` when one changes. An admin may take a picture away (also in Podium › Users) or
  change someone's name, never choose a picture for them. Without one, apps show the username and the drawn
  picture, as before.
- **A song's details, fixed by hand** (`encore.tags`, admins): title, artist, album, album artist, track, disc, year
  and genre (`getSongTags`, `setSongTags`), one song or the album's details on all its songs. The change is written
  into the file's own tags (MP3, FLAC, M4A, Ogg, Opus, WAV…), so every app and a later scan see it; where the file
  can't be written (a read-only server) it's kept on the server and laid over the file's tags at each scan. A file is
  only changed once a copy with the new tags is found to have the same sound; if it wouldn't, the change is kept on
  the server too. The song keeps its id, hearts, plays and playlists; an album renamed as a whole keeps its id too.
  `undoSongTags` brings back what the file said before the first change.
- **Suggested fixes** (`getTagSuggestions`), the likeliest first, each with how sure it is: what was asked for when
  the song was downloaded, Deezer (by the file's ISRC, else by name and length), MusicBrainz, Conductor's own rules
  ("Artist - Title" in the title, a track number in it, "(Official Video)" / "[320kbps]" / a site's name, letters
  garbled by the wrong character set), how the rest of the library spells the artist or album, and the file's name
  and folders. Or look the song up by words of your own. `tags_online = false` keeps it to what Conductor can tell
  by itself.
- **Songs whose details look wrong** (`getTagProblems`): no title or artist, garbled letters, the artist or a
  track number in the title, junk in a name, an artist or album spelt another way than on most of its songs, no
  album; each with the fix the rules would make, to apply in one go, and "it's fine as it is"
  (`ignoreTagProblems`). In Podium's "Fix details" tab and in Encore. Every app hears `songsChanged`.
- **Chorus** (collaborative playlists): `playlistShareStart/End`, `playlistShares`; friends open the link (on the Jam
  listener, `/jam/pl/<token>`), search your library and add songs to the real playlist; they can take out only
  their own. Links last 30 days, and take up to 500 songs from friends, however long the playlist is.
- **Repertoire**, your mixes (`getMixes`, `setMix`, `refreshMix`; per user, as real playlists): Discover Weekly (Mondays: 30
  songs you don't have, fetched on trial for a week), Release Radar (Fridays: new releases from followed and top
  artists), Daily Mix 1–6 (your library around your top artists, ~30% new to you, picked anew every day), Daylist (what you play at this
  time of day). Discover and Radar need the catalog (Deezer + slskd).
- **Marquee**, concerts near you (`getConcerts`, `refreshConcerts`): weekly, upcoming shows of the artists you play and follow
  near the town set in Encore; Ticketmaster with the key set there, else MusicBrainz events (`concerts`).
  Artists that couldn't be looked up keep their shows, and are looked up again within a day.
- **Libretto**, lyrics translation (`translateLyrics`, optional): translated or romanized line by line by a local **Ollama**
  (`ollama_url`, `translate_model`); kept once done.
- **Interlude**, the DJ (`getDjLine` / `djAudio`, optional): before a song, a line or two about it written by the same Ollama
  (`dj_model`, else `translate_model`) and read aloud by Piper (the dj-voice service, `dj_voice_url`), in 13
  languages. Only facts the library has (title, artist, album, year, genre, your plays and hearts); lines are kept.
- **Pitch**, song ID (`identifySong`, optional): a short recording is matched against your own library by the song-id
  service (`songid_url`). **Automix** (`getMixInfo`, optional): intro / outro / tempo from the mix analyzer's
  `info.jsonl` (`mixinfo_dir`); songs not measured yet are put first in its `wanted.txt`.
- **Ensemble** (Jam): `jamStart/State/Poll/End` for the app; the guest page on its own listener (`jam_listen`, default
  127.0.0.1:4535: nothing else is served there), with rate limits and covers only from the queue or guests' searches.
  Set `jam_public_url` to the address guests open (e.g. through Tailscale Funnel). One per account: started on
  another of your devices, it goes on there with the same link; 12 hours without a word from the app and it's over.
  **Listening along** (the host's choice, `jamStart` `listen`): guests hear the music on their own devices, in time
  with the host. The host's app sends a playhead (a position and the server's time it was that, `jamTime`); the page
  asks the server's clock (`/jam/<token>/time`), plays the song itself (`/jam/<token>/stream/<id>`: the playing
  song, the next 5 and the last 3, no other) and keeps to the playhead, a little faster or slower or with a jump;
  changes arrive at once (`/jam/<token>/events`); each listener says where it is (`/jam/<token>/here`), and
  everyone sees who is in sync (`people`).
- **Podcasts**: the whole Subsonic podcast API; feeds checked every 2 hours; episodes stream through from the
  podcast's server (with seeking) unless saved on the server (`downloadPodcastEpisode`, or `podcast_keep` newest
  per show; a saved episode is converted like a song when the app asks for another format or a lower bitrate,
  and kept in the same cache); played saved episodes go after `podcast_clean_days` (one
  saved after it was played stays until it's played again); covers fetched once and kept; progress and
  bookmarks per user. Episode and show ids are the same as music-lookup's. Adding, removing, refreshing and saving
  shows is for admins. Feeds, episodes and covers are fetched only from the internet, redirects included, never this
  computer or your network (`podcast_local = true` allows those).
- **Downloads are optional**: without slskd, Lidarr, YouTube Music or TIDAL, songs you don't have aren't shown
  (`catalog` is off unless set), and everything else works. Prelude sets the downloader up as one Docker container (slskd; Linux or Windows with
  Docker), on this computer's connection or inside a VPN (gluetun), or uses your own slskd.
- **Prelude finds your music**: with no music folder yet (or `--music auto`), the drives are listed (lsblk or
  /proc/mounts on Linux, the logical drives on Windows; label, size, free space, USB or not) with the music folders
  found near the top of each and their songs counted (a quick look: 5 seconds and 100,000 songs a drive at most).
  It offers the one with the most songs, else a new folder on the drive with the most free space (the downloads
  beside it), and on a USB drive the drive guard's file.
- **Prelude's services folder** (`services/` beside config.toml, one compose project, `docker compose up -d --build`):
  each service can be set up for you there, be one you already run, or be off, and its address and keys go into
  Conductor's settings by themselves. The downloader (`downloads.yml`); Lidarr (its key shared with Conductor, your
  music as its root folder); AudioMuse-AI (its database, web app and worker; it reads the library with its own,
  non-admin Conductor account); Pitch and Metronome (built on your computer from `helpers/`, seeing every music folder); and only with AI on,
  Ollama (or the one already running) and Interlude's voice. Everything listens on 127.0.0.1, on ports that don't
  clash; keys and logins are in files only you can read. `--docker lidarr,audiomuse,pitch,metronome,ai` does the
  same for `--yes` runs. Run again, each part keeps its port and the keys and passwords the service already holds,
  and a downloader inside the VPN stays inside it. Pitch's memory limit follows the number of songs.
- **On a domain** (`conductor setup domain`): your own domain with HTTPS (Caddy in the services folder, the
  certificate from Let's Encrypt, `/jam/` or a second name to the Jam listener; it checks the name points at this
  computer, and offers listening on 127.0.0.1 only), a Cloudflare Tunnel (no ports to open; the token in a file
  only you can read), or Tailscale Funnel (the commands shown, run only with a yes). Each sets `jam_public_url`.
- **Stagehand**, songs you don't have (from Deezer, marked ⬇ / ⏳ / ✕, `lookupState` for Encore): search also lists songs,
  albums and artists you don't have; an album shows its whole tracklist; an artist also lists the albums you don't
  have; `dz-…` ids work everywhere (a 30-second preview plays until the song is here). Heart a ⬇ song or album, or
  add a ⬇ song to a playlist: it's searched on Soulseek through **slskd** (one search every 12 s; the same album
  first, then FLAC over 320, right title/artist/length, no live/remix versions unless asked), downloaded, filed as
  `Songs/<Artist>/<Artist> - <Title>.<ext>`, scanned, then hearted / added. Also `lookupSongs`, `getDiscoveries`,
  `getSongDiscoveries`. Set `slskd_url`, `slskd_api_key` and `slskd_downloads`; filing needs **write access** to the
  music folder. Apps listed in `catalog_skip_clients` (default: Symfonium) never get ⬇ items.
- **Stagehand**, more places than Soulseek: **YouTube Music** (`youtube_music`, through yt-dlp) and **TIDAL**
  (`tidal_downloads`, through tiddl signed in to your own TIDAL account: `conductor tidal login`; the songs are
  found with TIDAL's free API key, by ISRC first). Each works without the others, and none needs slskd. A song asked
  for goes to them in `download_order` (default: TIDAL, Soulseek, YouTube Music): the first that has the song gives
  it, and one that doesn't passes it on at once. Only the song itself is taken (the title, an artist and the length
  within 8 seconds; no live, remix or cover version unless that's what was asked), from YouTube Music only its
  songs, never a video; YouTube Music's file (Opus or AAC, as it is there, not converted) is tagged with the song's
  title, artists, album and year. A place that fails is asked again later (after half an hour, then longer; 4
  times at most), and one that doesn't have the song once more an hour later; a song none of them has is "to pick by hand" as before, and one that was already there when you turn a
  place on is asked from it too. Where each song came from is in Podium and `getRequests` (`source`). With
  `upgrades`, a lossy file from YouTube Music or TIDAL is later swapped for FLAC from Soulseek when slskd is set.
  The kill switch covers them: with `downloads_require_vpn`, YouTube Music and TIDAL are only asked through
  `proxy` (set it to your VPN's proxy), and wait while the VPN check fails or no proxy is set. yt-dlp, deno (which
  yt-dlp needs for YouTube) and tiddl are in the Docker image; elsewhere install them (`ytdlp`, `tiddl` say where).
- **Instant play** (`instant_play`, on; needs `youtube_music`): a ⬇ song is heard at once, while its copy to keep is
  downloaded. `stream` of a song you don't have starts it from YouTube Music through yt-dlp and sends it as it
  arrives (the whole song, with its length and seeking), within a few seconds; the 30-second preview or silence is
  only what's left when it can't (YouTube Music doesn't have the song, doesn't answer within 25 seconds, or the kill
  switch holds it). The copy to keep comes from `download_order` as ever: when YouTube Music's turn comes, the file
  that was played is the one kept (not fetched twice), and when TIDAL or Soulseek bring the song, what was played is
  thrown away. It's only in the cache (`cache/instant`, two hours at most). Apps that hold (`hold=true`) add
  `instant=true`; `lookupSongs` says `instant` (the server plays songs at once) and each song's `instant`
  (finding, playing, failed). Podium › Status says whether it's on, and why not. **A Soulseek download is heard
  while it arrives** when `slskd_incomplete` is set (slskd's incomplete folder as Conductor sees it), where YouTube
  Music is off or doesn't have the song: slskd writes a download in order from its first byte, and what's there is
  copied into the cache as it comes and sent the same way, so the song (the file itself: FLAC, MP3) starts when the
  other person's upload does. One waiting in a queue is silence for an app that holds, which is told `failed`, then
  `playing` once the download has begun. An .m4a waits until it's whole. **A torrent is one more place to hear it
  from** when Prowlarr and qBittorrent are set (`prowlarr_url`, `qbittorrent_url`, `qbittorrent_downloads`): Prowlarr
  is asked for the song's album (public trackers only), the release most people have is added to qBittorrent with
  the tag `conductor`, only the song's file is fetched, in order, and what its pieces say is here is copied into the
  cache and sent the same way. It's asked 12 seconds after the Soulseek download and whichever has something to
  hear first plays; nothing of it is kept, and the torrent goes again five minutes after it was last played from.
- **Stagehand**: better copies (`upgrades`, on): when there's nothing else to download, a song it filed from another album than
  the one asked for is looked for once on that album, and a lossy one as FLAC. The new file is checked (it reads, the
  right length) before it replaces the old one; the song keeps its id, hearts, plays and playlists. Only songs in
  `Songs/`, never Lidarr's album folders.
- **Audition** (songs on trial): play or queue a ⬇ song (any app's "now playing", or Encore's `lookupSongs?fetch=true`) and it's
  downloaded into `Trial/` and listed in your "On trial" playlist; `stream?hold=true` plays silence until it's here.
  Heart it, add it to another playlist or rate it 4+ to keep it (it moves to `Songs/`, same id); take it out of
  "On trial" to delete it now; the rest go `trial_hours` (24) after they arrive; at most `trial_per_day` (40) a day.
- **Lidarr's wanted albums** (what Soularr did): every `lidarr_interval_min` (5), up to `lidarr_albums_per_run` (20)
  missing albums are searched on Soulseek; one user's folder with the whole album (as many FLAC / MP3 320 files as
  tracks, `lidarr_match_ratio` of the track names, the artist in the path) is downloaded, renamed
  "<Artist> - <Album>" and handed to Lidarr (`DownloadedAlbumsScan`). A user whose copy fails isn't tried again.
  Set `lidarr_url`, `lidarr_api_key`, and `lidarr_downloads` when Lidarr sees the downloads folder at another path.
- **AudioMuse-AI** (optional; set `audiomuse_url` / `audiomuse_token`): `getSonicSimilarTracks` and `findSonicPath`
  from AudioMuse's analysis, and Encore's read-only recommendation calls at `/rest/audiomuse/<endpoint>` (an
  allow-list, logins never passed on). AudioMuse comes first; without it (or for a song it doesn't know, or when it
  hasn't answered in 8 seconds, and then for the next two minutes) Conductor's own analysis answers, and only for a
  song not analysed yet do these say "not available" (apps fall back).
- **Scrobbling, for everyone** (`encore.scrobbling`): each user links their own **ListenBrainz** (their token,
  checked with ListenBrainz) and **Last.fm** (approved on Last.fm's own page; the server needs `lastfm_api_key` and
  `lastfm_secret`), in Encore's settings. Plays and "playing now" go to every service they linked; plays a service
  couldn't take are kept and sent later, in order. Tokens and session keys are stored encrypted, as passwords are; a
  link Last.fm or ListenBrainz stops accepting is shown as needing renewal. The settings' `listenbrainz_token` is the owner's.
- **ListenBrainz discovery**: its playlists made
  for you (`listenbrainz_user`; Weekly Exploration, Weekly Jams, Daily Jams — `discovery`) become playlists: songs
  you have go straight in, the rest are downloaded into `Discovery/` and join as they arrive; when the next list
  comes, songs you didn't keep (heart, 4+, another playlist) are deleted and kept ones move to `Songs/`. (Explo's job.)
- **Spotify sync** (spotify-sync + `music-download songs`): every 6 hours your Spotify Liked Songs and chosen playlists
  become playlists here ("Synced from Spotify"), in Spotify's order, Liked Songs hearted with the time you liked them
  there, so your hearts are in Spotify's order too. A song you unlike on Spotify loses the heart the sync gave it; one
  whose heart you take off here stays so, though it's still in Spotify's Liked Songs. Between syncs, a change to
  your Liked Songs is noticed within `spotify_check_minutes` (10) and they're synced then. Songs you don't have are
  matched on Deezer (ISRC first) and asked for. The login and choices come from spotify.py's folder via
  `import-music-lookup`.
- **Imports waiting**: at most 5 per user (being read, or read and not started), each up to 2 GB; start or discard
  one to make room. Uploads not started are removed after a day.
- **Transpose**, imports from other services (`conductor import`, Podium's Transpose tab, `encore.import`): your liked songs
  (→ hearts), saved albums (→ starred), followed artists (→ follows), playlists (in order), listening history (→ plays
  with their times; under 30 s → skips), ratings, play counts and podcasts (an admin's import only: they're the same for everyone), from:
  Spotify (account data, extended streaming history, Exportify CSVs, or the signed-in account), Apple Music / iTunes
  (Library.xml, Apple's privacy export), YouTube Music (Google Takeout; history as JSON), Last.fm (by user name;
  `lastfm_api_key`), ListenBrainz's export, Deezer (a public profile), and M3U / CSV playlists. The format is told
  from the files. Songs are matched by Spotify id, ISRC, MusicBrainz id or path first, then by name (a live, acoustic
  or remixed version only by the same version, else it's a song you don't have); you see what was found, the match
  rate and what would change before anything does; plays already there aren't added twice,
  and the playlists an import made are updated by the next one from the same service;
  each import can be undone; songs you don't have can be asked for (off unless you give a number). Only music data is
  read: IP addresses, countries, devices and searches in the exports are never stored, and an upload is deleted
  once imported. `--to URL --as USER` sends an import to any Subsonic server instead (stars, playlists, past plays
  as scrobbles with their time: checked with Navidrome 0.64); note that such a server passes the plays on to
  ListenBrainz / Last.fm if you linked them there.
- **A playlist or album by its link** (Transpose; Encore's "Import a playlist", Podium's Transpose tab,
  `conductor import <link>`, `importLink`): paste what the other app's Share → Copy link gives you, from Spotify, Apple
  Music, Deezer or TIDAL (also `spotify:playlist:…`, `spotify.link` and `link.deezer.com` share links, and a Deezer
  profile for everything public on it). You see what was found first, or it's brought in at once.
  - *A playlist* becomes a playlist here, in its order, with the songs you have. The songs you don't have are asked
    for (if you say so; they need downloads set up) and each goes to its place in the playlist when it arrives, not to
    the end.
  - *An album* is hearted, and the songs of it you don't have are asked for.
  - *Again, it updates:* the playlist remembers its link, so pasting the link again (or "Update" in Encore) brings
    the same playlist up to date with the other service, also once you've renamed it here: songs added there are
    added, songs removed there go, the order follows. Songs you added here by hand don't survive an update; unlink the
    playlist to keep it as it is.
  - *Kept up to date:* a linked playlist can be read again by itself every `link_sync_hours` (a day), for playlists
    that change (a weekly one, a friend's). One that can't be read any more, or only in part, keeps its songs
    and says why.
  - *What it needs:* Spotify, Apple Music and Deezer need no account and no key. Only what's public (or shared by
    link) can be read. Spotify without a sign-in gives a playlist's first 100 songs (the server's own Spotify
    sign-in, when Spotify sync has one, gives them all, for its owner and admins); Apple Music's page gives about
    the first 100 as well; TIDAL needs its free API key on the server (`tidal_client_id`, `tidal_client_secret`).
    YouTube Music and Amazon Music links aren't read (their exports are).
  - Each is an import like the others: it can be undone, and each user's linked playlists are their own.
- **Recital**, the web player at `/` (also `/web`), built in: sign in, browse, search, queue, star, scrobble; a song the browser can't play (Apple Lossless, say) is converted for it; phone and desktop, no outside files.
- **Podium**, the admin page at `/admin` (admins only): status, scan now, songs asked for (retry / cancel), picking a Soulseek file by hand for songs the automatic search couldn't get (or saying which song you already have, or sending a file),
  where songs are downloaded from and whether each place is ready, fixing songs' details (the songs that look wrong, suggested fixes, undo), Lidarr albums,
  users (add, with their own library or the shared one; set password, new API key, change the library),
  and **Settings**: every setting from the settings reference, changed in place (keys and passwords kept in
  secrets.toml and never shown; a restart uses them).
- `GET /health` says `ok` or `degraded` (a music folder isn't connected).

See `docs/api/` for the extension list.
