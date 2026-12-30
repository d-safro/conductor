# Changes

What changed in each release, newest first. The full notes for each are on the
[releases page](https://github.com/d-safro/conductor/releases); what stays the same from 1.0 on is in
[docs/STABILITY.md](docs/STABILITY.md).

## 1.17.0 (2026-12-30)

Your liked songs follow Spotify's, in the same order.

### Changed
- **A song you like on Spotify comes over within about 10 minutes,** not at the next sync up to six hours later. Spotify is
  asked every 10 minutes whether your Liked Songs changed (`spotify_check_minutes`; 0 turns it off).
- **A song you unlike on Spotify loses its heart here too,** at the next Spotify sync. Until now it left the "Liked Songs"
  playlist but kept its heart. A song you hearted only here keeps it.

### Fixed
- **A liked song that arrives later goes to its place in Spotify's order at once.** Its heart had the time it arrived
  until the next sync, up to six hours later, so new downloads were at the top of Liked songs. The ones still being looked for are listed in Spotify's order as well.
- **Spotify sync no longer stands still when Spotify asks it to wait for hours,** and one that failed is tried again after
  an hour, not after six.

## 1.16.0 (2026-12-29)

The moderate and minor bugs of the bug hunt: 112 fixes.

### Changed
- After most of the music goes missing, Podium asks before it takes it as deleted ("I deleted them").
- Folders named `.Trash*`, `$RECYCLE.BIN`, `#recycle`, `.stversions`, `.snapshots` and the like are no longer read as
  music.
- Torrents tagged `conductor` that nobody plays from are removed from qBittorrent. Two Conductors shouldn't share one
  qBittorrent.
- An Ensemble started on a second device moves there. One whose host's app went away without End closes after 12 hours.
- Hearting a song you don't have while Deezer is away gives an error instead of "ok".
- A blank line in Docker's `.env` counts as not set, and no longer hides what's saved in Podium.
- `getNowPlaying` says where in the song each listener is, and a paused song no longer shows as playing.

### Fixed
- **Library:** WMA, .oga, .alac and DSF files, Opus saved as .ogg and files with the wrong ending show with their names
  and length. A song tagged with several artists shows all of them, and a search for any of them finds it. Songs keep
  their details when the music drive drops during a scan, and deleted songs no longer come back from a trash folder.
- **Changing details:** other tags stay in an MP3, Undo gives back every artist, genre and the full date, and a change to
  an album goes on to its last song when the app is closed meanwhile.
- **Playing:** a song converted while the drive failed isn't cut short from then on, an Opus song over the asked bitrate is
  sent as Opus, and a download that goes on after the file changed starts again instead of joining two files.
- **Songs you don't have:** half a song from YouTube Music is no longer kept, a song you heart and then play is
  downloaded once, a cancelled one isn't downloaded, and Retry no longer gives it twice. Failed downloads no longer pile
  up in slskd, and a Lidarr album still arriving isn't given up after six hours.
- **Playlists:** two changes at the same moment are both kept, friends can add songs to one of 500 songs or more, and
  smart playlist rules match names in any alphabet whatever the capitals.
- **Imports and Spotify:** a song you un-heart here stays un-hearted, a linked playlist isn't cut to 100 songs when its
  service has a bad moment, and undoing an import gives back play counts and dates. Moving from Navidrome works from
  0.53 on. YouTube Music history in any language is read.
- **Mixes:** Daily Mixes are different every day, Release Radar shows this week's songs, and mixes are made later when
  Deezer can't be reached instead of not until next week.
- **Ensemble and friends:** friends keep hearing the music when Conductor restarts, stop when you pause, and can search
  together without "Slow down a little".
- **Podcasts:** loosely written feeds can be followed, an episode you hear again goes on where you stopped, and finished
  ones aren't fetched and deleted every 10 minutes.
- **Web pages:** Recital and share links play Apple Lossless and other songs the browser can't, and pass over broken ones.
- **Lyrics:** your own files from other programs show whole and at the right time. Romanize works for Bulgarian, Serbian,
  Persian, Urdu and every other language in another alphabet.
- **Setup:** "No" turns ListenBrainz, Last.fm, Jam's public address and the proxy off. A backup can be restored with
  `config.toml` on another disk than the data. A wrong qBittorrent password no longer locks you out of it every hour.
- **Security:** the debug log no longer shows your password when you sign in a computer with a code, and a feed or library
  file made to do harm can't end the server.

## 1.15.0 (2026-12-28)

### Changed
- **A song you don't have starts sooner.** Instant play from YouTube Music:
  - remembers which video a song is, once a look has said so (`youtube_match`): playing it again, or keeping it,
    goes straight to that video, with no search and no other results looked at first. A remembered video that's
    gone is forgotten, and the search finds the song as before.
  - asks again when its search gives nothing at all: YouTube Music now and then says "No results" for a song it gives
    a second later, and the song then waited for its download. The search is also about 0.3 s quicker (its page isn't
    loaded, only its results).
  - keeps yt-dlp loaded (`ytdlp_warm`, on): each run is a copy of one Python that has yt-dlp loaded already, so it
    starts at once instead of most of a second later, twice for each song. Only where yt-dlp is a Python script
    (pip, pipx, uv as in the Docker image, or its one-file zip), on Linux and macOS; elsewhere it runs as before.
  - gets the next song ready before its turn: `lookupSongs` with `ahead` (Encore names the next song in its queue)
    finds and downloads it from YouTube Music at once, so it starts with no wait, also when it's skipped to. Nothing
    is kept or asked for by it, and no Soulseek download or torrent is begun for it.

### Security
- **Changing your own password needs the current one** (`currentPassword` of `changePassword` and `updateUser`), and
  a changed password ends your other sign-ins. An Encore from before this can't change your own password any more; it
  says so. Update the app, or use Podium or `conductor user passwd`.
- API keys can be listed and removed: in Podium, with `conductor apikeys NAME [remove ID|all]`, or by an app
  (`getApiKeys`, `deleteApiKey`). They stay valid when the password changes.
- A flood of failed sign-ins can't fill the server's memory any more.
- One device with an old password no longer locks out your other devices at the same address. Behind a proxy,
  `trusted_proxies` (new, empty) names the proxies whose word Conductor takes for a caller's address.

### Fixed
- **Correcting a song's details can't ruin its sound any more.** Some M4A files lost their sound for good when a tag
  was changed. The change now goes into a copy, whose sound is compared with the file's before it takes its place.
- **A song whose file was renamed or moved keeps its hearts, plays and places in playlists**, and music copied to another
  folder no longer shows every song twice.
- An artist's or album's corrected capitals show in the lists, and an album renamed back has its old name again.
- Another version of a song (live, acoustic, a remix, Part 2) is no longer taken for the song itself when importing or
  syncing. One an earlier Spotify sync mixed up is looked up again at the next sync.
- A song you heart while others are being looked for on Soulseek is looked for next, and finished downloads are
  filed at once.
- Soulseek downloads that aren't in the folder set as `slskd_downloads` say so and no longer stop the others; files
  slskd renamed are found. With no such folder at all, Soulseek waits after forty songs instead of filling slskd's disk.
- Moving from Navidrome 0.66 works.
- In Docker, `TZ` works: the Daylist, mixes and stats go by your time zone. A compose file from an earlier setup needs
  a `TZ` line.
- `conductor` finds the data folder you chose in setup by itself. If yours isn't found, run `conductor setup server`
  once and give the same folder.
- Setup says so when a server in use is given another data folder: its accounts, playlists and plays stay in the old one.
- Opening Encore again no longer repeats remote commands it already did, and remote control and guests' songs work
  again right after the server restarts.

## 1.14.0 (2026-12-19)

### Added
- **Ensemble: friends hear the music on their own devices, in time with you.** Until now a Jam's link let friends
  add, reorder and skip songs, and only the host's device played. With listening turned on by the host (Encore's
  switch; `listen` of `jamStart`), the guest page has **Listen along**: it plays the song itself, at the host's
  place in it, wherever the guest is.
  - **One clock.** The host's app says where it is as a playhead: a position and the server's time at which it
    was that (`state.play` in `jamState`). Every device asks the server for its clock (`jamTime`,
    `/jam/<token>/time`) and works out where the song is now, so nobody's own clock has to be right.
  - **Staying there.** The page compares its player with the playhead four times a second: a little off, it plays
    3% faster or slower (the pitch stays) until it's within 20 ms; more than 0.4 s off, it jumps. A pause, a seek
    or a skip by the host arrives at once on a live stream (`/jam/<token>/events`), not at the page's next
    question. The next song is loaded while the current one plays, so the change is on time; if the host's phone
    is away at the end of a song, the page goes on to the next one in the queue by itself.
  - **Who is where.** Each listener says where it is every 5 seconds (`/jam/<token>/here`). The page lists
    everyone ("Here now": in sync, catching up, buffering, not listening, and the place in the song), and the
    host's app gets the same list from `jamPoll` (`people`).
  - **Only what's playing.** A guest can load the playing song, the next 5 in the queue and the last 3 that played
    (`/jam/<token>/stream/<id>`, the file itself, with seeking): no other song of the library, whatever its id,
    nothing while listening is off, and nothing once the Jam has ended. Limited per address like the rest of the
    page.
  - Nothing new to set up: it's all on the Jam listener you already have (`jam_listen`, `jam_public_url`). A Jam
    started by an app from before this (no `listen`) is as it was: no sound for guests.
  - For apps: `encore.jam` is now version 2 (docs/api/encore.jam.md).
- **Your picture and your name.** Each account can choose a picture and a name to show instead of the username
  (for Encore's account area). Apps that don't know about them see what they always did.
  - The picture can be a JPEG, PNG or WebP of up to 8 MB. Conductor cuts it to the square in its middle, scales it
    to 512×512 and keeps it as a new JPEG, so nothing else of the file is kept: a phone photo's location goes.
  - Anyone signed in to the server sees everyone's pictures; nobody else does.
  - Only you choose your picture. An admin can take someone's picture away (also in Podium › Users, which now shows
    everyone's picture and name) and change their name, but not put a picture on them.
  - The pictures are kept in `avatars/` in the data folder, go into backups and come back with a restore, and go
    when their account is deleted.
  - For apps: `displayName` and `avatar` on `getUser` and `getUsers`, the new calls `setAvatar`, `deleteAvatar` and
    `setProfile`, `size` on `getAvatar` (with an ETag), and the `profile` live event (`encore.account`,
    docs/api/encore.account.md).

## 1.13.0 (2026-12-18)

### Added
- **Instant play: a song you don't have is heard at once**, while the copy to keep is downloaded. With
  `youtube_music = true`, playing a ⬇ song starts it from YouTube Music (through yt-dlp) within a few seconds, and
  it plays as it arrives: the whole song from its beginning, with seeking, not the 30-second preview or silence.
  The copy to keep still comes from the places in `download_order`, as before.
  - When it's YouTube Music's turn in `download_order`, the file that was just played is the one that's kept (not
    downloaded a second time). When TIDAL or Soulseek bring the song, what was played is thrown away.
  - What's played is only ever in the cache (`cache/instant`), for two hours at most, and gone on a restart.
  - The same care as for downloads: only YouTube Music's songs, the right title, artist and length, no live or
    remix version unless asked; the kill switch (`downloads_require_vpn`) holds it too.
  - A song that can't be played at once (YouTube Music doesn't have it, or doesn't answer within 25 seconds) waits
    for its download as before. `instant_play = false` turns all of this off.
  - For apps (`encore.catalog`): `stream` of a `dz-t-…` id gives the song itself; with `hold=true`, add
    `instant=true` to get it (apps that only send `hold=true` get silence as before). `lookupSongs` says whether
    the server plays songs at once (`instant`) and how each one is going (`instant`: finding, playing, failed).
  - Podium › Status says whether songs you don't have play at once, and why not.
- **A Soulseek download is heard while it arrives.** With `slskd_incomplete` set (slskd's incomplete folder, as
  Conductor sees it; reading is enough), a song you don't have plays from what has arrived of it as soon as the
  other person's upload begins: the file itself, FLAC or MP3, from its beginning, while the rest follows. It's used
  where YouTube Music is off, or doesn't have the song. A song still waiting in someone's queue is waited for as
  before, and starts the moment its download does (Encore is told: `instant` goes from `failed` to `playing`). An
  .m4a can't be played before it's whole, and waits.
- **A torrent as one more place to hear a song from**, where YouTube Music is off or doesn't have it. With
  Prowlarr and qBittorrent set (`prowlarr_url`, `prowlarr_api_key`, `qbittorrent_url`, `qbittorrent_downloads`,
  and qBittorrent's sign-in where it asks for one), Prowlarr is asked for the song's album, the release most people
  have is added to qBittorrent, and of it only the song's file is fetched, in order from its first piece. What has
  arrived of it plays as a Soulseek download does (FLAC, MP3: the file as it is).
  - It's asked alongside the Soulseek download, 12 seconds after it, and whichever has something to hear first is
    what's played. A torrent takes its time too (Prowlarr's search, then the people who have it): expect tens of
    seconds, not the few that YouTube Music takes.
  - Nothing of it is kept: the copy to keep still comes from `download_order`. The torrent carries the tag
    `conductor` in qBittorrent and goes again, with its files, five minutes after it was last played from (the
    album's next song starts sooner while it's there); the ones a run that ended badly left behind go when
    Conductor starts. No other torrent in qBittorrent is ever touched.
  - Only torrents from trackers Prowlarr lists as public are used: taking one file and leaving is against a
    private tracker's rules.
  - Only for a song an app is waiting for (Encore playing it), never for a preview. The kill switch
    (`downloads_require_vpn`) holds it: nothing is added while the VPN check fails.
  - Podium › Status says when songs can play from a torrent, and what's wrong with Prowlarr or qBittorrent when
    something is.
- **Fix a song's details by hand** (`encore.tags`, admins): title, artist, album, album artist, track, disc, year and
  genre, for one song or with the album's details on all its songs. The change is written into the file's own tags,
  so every app sees it; on a read-only server it's kept on the server instead. The song keeps its id, hearts, plays
  and playlists, and **undo** brings back what the file said before.
- **Suggested fixes**, the likeliest first: what was asked for when the song was downloaded, Deezer, MusicBrainz,
  Conductor's own rules ("Artist - Title" as the title, a track number in it, "(Official Video)", garbled letters),
  how the rest of your library spells it, and the file's name and folders. Or look it up by your own words.
  `tags_online = false` turns the lookups off.
- **The songs whose details look wrong**, listed with the fix the rules would make, to apply in one go or to leave
  as they are.
- **A song that wasn't found, settled by hand** (`encore.requests` version 2): "I already have it" (`matchRequest`)
  says which song in your library is the one you asked for; it's hearted and added to the playlists it was meant
  for, and nothing is downloaded. An admin can also send a file of their own (`uploadRequestFile`). Neither needs
  slskd. Searching Soulseek your own way and picking a file is as it was.
- Podium: a "Fix details" tab, and "I already have it" and "Send this file" under "Pick by hand".
- For apps: `getSongTags`, `getTagSuggestions`, `setSongTags`, `undoSongTags`, `getTagProblems`,
  `ignoreTagProblems`; `canMatch` and the `upload` action on requests; the `songsChanged` event.

### Changed
- **Soulseek downloads are there sooner.** A search's results are used the moment it ends (the 12-second gap
  between searches is waited out before the next search, not after this one: about 3 seconds each), and a
  download that began in the last ten minutes is looked at every 2 seconds, not once every 30 (a finished song
  was noticed 15 seconds late on average).

### Unchanged
- Nothing plays from YouTube Music unless `youtube_music` is on, nothing is read from slskd's incomplete folder
  unless `slskd_incomplete` is set, and Prowlarr and qBittorrent aren't asked anything unless they're set.
- Nothing is retagged by itself: a file changes only when an admin says so, one song (or one album) at a time. The
  upgrade only adds two tables to the database (migration 35).

## 1.12.0 (2026-12-17)

### Added
- **YouTube Music and TIDAL as places to download from**, beside Soulseek. A song you ask for (a hearted ⬇ song, a
  ⬇ song added to a playlist, a song on trial, an import's songs) goes to the places you've turned on in
  `download_order` (default: TIDAL, Soulseek, YouTube Music): the first that has it gives it, one that doesn't
  passes it on at once. Each works without the others, so songs you don't have no longer need slskd.
  - `youtube_music = true`: through yt-dlp. Only YouTube Music's songs (never videos), the file as it is there
    (Opus or AAC, not converted), tagged with the song's title, artists, album and year.
  - `tidal_downloads = true`: through tiddl, signed in to your own TIDAL account with `conductor tidal login`; the
    songs are found with TIDAL's free API key (`tidal_client_id`, `tidal_client_secret`, the same as for TIDAL
    links), by ISRC first. `tidal_quality` (low, normal, high, max; default high, which is FLAC).
  - Only the song itself is taken: its title, one of its artists and its length (within 8 seconds); no live, remix
    or cover version unless that's what you asked for.
  - A place that fails is asked again later (4 times at most); songs that were "to pick by hand" before are asked
    from a place you turn on now.
  - With `upgrades` (on), a lossy file from YouTube Music or TIDAL is swapped for FLAC from Soulseek later, when
    slskd is set up.
- **The kill switch covers them:** with `downloads_require_vpn`, YouTube Music and TIDAL are only asked through
  `proxy` (your VPN's proxy), and wait while the VPN check fails or no proxy is set. Without the kill switch they
  use `proxy` when it's set, else the server's own connection.
- Podium › Status shows the places songs are downloaded from, in order, and what each is missing (the program, the
  sign-in, the API key, the proxy); "Songs asked for" shows where each came from. `getRequests` (`encore.requests`)
  gives `sources` and each request's `source`.
- The Docker image has yt-dlp (with deno, which it needs for YouTube) and tiddl. Other installs need them on PATH,
  or `ytdlp` / `tiddl` saying where they are; `ytdlp_args` adds arguments (cookies, when YouTube asks to sign in).

### Changed
- **Lists travel at a fifth of the size.** Answers that are text (JSON, XML and the pages: Podium, the player, Jam,
  shared links) are sent gzipped to any app or browser that says it reads gzip, which Encore and browsers do without
  being asked. A page of 500 songs is 116 KB on the wire instead of 557 KB, so copying a 20,000-song library moves
  about 5 MB, not 22 MB. Music, pictures and downloads go out exactly as before (they are compressed already), and
  so do answers under 1 KB and the event stream. An app that doesn't ask gets what it always got.

### Unchanged
- Nothing is asked from YouTube Music or TIDAL until you turn them on; with both off, downloads work exactly as in
  1.11. The upgrade only adds to the database (migration 34: where each song came from).

## 1.11.0 (2026-12-16)

### Added
- **A library for each account** (`encore.library`): one server, one set of files, and each person can have their own
  library on it. An account with its own library starts empty and lists only what that person adds: a song they
  heart or rate 4 or 5, an album they heart, a song in a playlist of theirs, a song they ask for (⬇), or "Add to my
  library" (`addToLibrary`); `removeFromLibrary` takes one out again. Their lists, genres, mixes, radio and smart
  playlists are made from it. They still find everything on the server by searching (marked `inLibrary: false`, after
  their own), can list all of it (`library=server`) and can play any of it; nothing is copied.
- **Your account and every account you already have are unchanged:** they share the server's library, as before,
  with every song, album, heart, playlist and play they had. The upgrade only adds to the database (migration 32);
  it moves, retags and deletes nothing. An upgrade test from a 1.9.0 database checks exactly this.
- **Choosing the kind of library:** Podium › Users asks when you add someone (their own library is preselected) and
  switches an account later, to its own library keeping everything it sees now or only its hearts and playlists, and
  back. Also `createUser` / `updateUser` with `ownLibrary`, `setLibrary`, and `conductor user add NAME --own-library`.
  Accounts made by an app that doesn't say share the library, as accounts always did.
- **Songs fetched for someone's own library stay out of the shared one.** If everyone who had such a song takes it
  out, Podium › Users lists it under "Songs in nobody's library", to delete or to add to the shared library.
- The `library` event tells an account's devices when its library changed.

## 1.10.0 (2026-12-16)

### Added
- **A playlist or album by its link:** paste what Share → Copy link gives you in Spotify, Apple Music, Deezer or
  TIDAL (in Encore's "Import a playlist", Podium's Transpose tab, or `conductor import <link>`). A playlist becomes a
  playlist here in its order; an album is hearted. The songs you don't have are asked for if you say so, and each
  goes to its place in the playlist when it arrives.
- **The same link updates it:** a playlist remembers where it came from, so pasting its link again, or "Update",
  brings the same playlist up to date (also once it's renamed here) instead of making another. A linked playlist can
  also be kept up to date by itself, read again every `link_sync_hours` (a day).
- Spotify, Apple Music and Deezer links need no account or key (public playlists; Spotify's and Apple Music's public
  pages give about a playlist's first 100 songs). TIDAL links need TIDAL's free API key: `tidal_client_id`,
  `tidal_client_secret`.
- `encore.import` version 2: `importLink`, `getLinkedPlaylists`, `updateLinkedPlaylist`, `unlinkPlaylist`;
  `startImport` takes `askMissing=all` and `keepSynced`, and an import's report lists the playlists it made or
  updated (`report.changes.lists`).

### Changed
- An import can ask for up to 2000 of the songs you don't have (it was 500).

## 1.9.0 (2026-12-15)

### Added
- **Search forgives:** in every app (`search3` / `search2`), Recital and the guest pages of Ensemble and Chorus.
  Names are compared lower case, without accents or punctuation, so "beyonce" finds Beyoncé, "acdc" AC/DC and
  "dont stop me now" Don't Stop Me Now. A word that's nowhere in your library is taken as misspelt and the nearest
  words stand in for it ("beatls", "bohemain rapsody", "led zepelin"), and a word too many is let go ("bohemian
  rhapsody by queen").
- **The best match first:** results used to come in alphabetical order. Now a whole word comes before part of one,
  the title before the artist before the album, an exact title first, and among equals what you play most.
- **Filters:** `artist:` `album:` `title:` `genre:` `year:` in any app's search box, alone or with words:
  `artist:"pink floyd" year:1973`, `genre:jazz year:1955-1965`, `year:90s`.
- **Songs by their lyrics** (`encore.search`): `searchLyrics` gives the songs that have the words, each with the line
  where, also misspelt or half remembered. In any app, `lyrics:` in the search box does the same, and a search that
  matches no song's name gives the songs that sing it. Recital shows them under "In the lyrics".
- **Lyrics for the whole library** (`lyrics_fetch_all`, on unless you turn it off, and only with `lyrics_online`):
  the lyrics in your files and the ones already looked up are searched at once; the lyrics of every other song are
  looked up from LRCLIB in the background, one every 3 seconds, the most played first.

### Fixed
- **Songs you don't have (⬇) for a search of several words:** a ⬇ result was kept only when everything typed was in
  one of its names as typed, so "queen bohemian rhapsody" (the artist, then the title) listed none. Each word may now
  be in any of them, and may be misspelt as the library search allows.

### Changed
- Signs in a search count for nothing ("ac/dc" and "ac dc" are the same search), and a search of signs alone finds
  nothing. An empty search still lists the whole library, as apps that copy it expect.

## 1.8.0 (2026-11-28)

### Changed
- **Hearting an album is like Spotify's "save album":** hearting a ⬇ album (one you don't have yet) asked for each
  of its songs as a hearted song, so every one landed in Liked songs and the album itself wasn't hearted. Its songs
  are still downloaded and kept, but once they're here the heart goes on the album, which shows with your liked
  albums; Liked songs keeps only the songs you hearted. The ⬇ album shows as hearted while its songs are on their
  way. Unhearting it takes the heart off the album and stops asking for its songs that haven't come; a song you
  hearted yourself stays hearted. Albums already in your library were never affected.

## 1.7.3 (2026-11-28)

### Fixed
- **Liked songs liked in the same second keep Spotify's order:** songs liked together (an album's) have the same
  time on Spotify, so their hearts tied and they could come out in any order. Each one is now hearted a second
  below the one above it in Spotify's list, so the order is exact (the times differ by seconds at most).

## 1.7.2 (2026-11-28)

### Fixed
- **Liked songs in Spotify's order:** Spotify sync hearted each liked song with the time of the sync (or of its
  arrival), so the hearted list, newest heart first, was in the order songs reached the server. Each song's heart
  now has the time it was liked on Spotify, set again every sync, which also corrects earlier syncs and songs that
  arrived since. A heart made only here keeps its own time.

## 1.7.1 (2026-11-24)

### Fixed
- **An album named with a subtitle shows all its songs:** an album filed as "Акустика: История Аквариума - Том I"
  is just "Акустика" on Deezer, so its page showed only your songs. Conductor now also looks for its main title
  (before ": " or ". "), for each name of an artist written "Aquarium [Аквариум]", and for the title alone when
  Deezer has the artist under a name in another alphabet ("Aquarium" for "Аквариум"). A match by the main title
  counts only when at least half your songs are on it.

## 1.7.0 (2026-11-24)

### New
- **Remove a song for good** (`encore.removeSongs`, admins only; Encore 1.19's "Remove from library…"): a song and
  every other copy of it (the same title by the same artist, as long, in any library) is deleted from the server.
  The app asks what would go first and shows each file. Then the files go, the song leaves every playlist and play
  queue, a song Conductor downloaded is set aside so it isn't fetched again, and every app hears it and drops its
  download. Nothing is deleted without `confirm=permanently`, or when the drive isn't connected or the server is
  read-only.

## 1.6.0 (2026-11-23)

### New
- **An album's song list is kept once it's looked up:** opening an album that Conductor matched to Deezer reads the
  list it kept, not Deezer again, also after a restart and once you have every song. Each song on it points to your
  copy, or, for one you don't have, to its download, and to your copy once it arrives.

### Fixed
- **Songs fetched for an album join it:** a song asked for from an album of yours (⬇ on it) is tagged, when it's
  downloaded, with the album's name, artist, year and genre and its own disc and track number there, instead of
  keeping the tags of whoever shared it, which made it an album of its own (or several).
- **Songs with no disc number play in order with those on disc 1:** they were listed before disc 1, so an album with
  some songs tagged "disc 1" and others with no disc started in the middle.

## 1.5.3 (2026-11-23)

### Fixed
- **After upgrading, albums are completed the new way at once:** an album 1.5.1 or older found nothing for on Deezer
  was kept as "nothing" for a week, so 1.5.2's "Various Artists" search didn't reach it until then. Those are
  looked for again now.

## 1.5.2 (2026-11-23)

### Fixed
- **Albums Deezer lists as "Various Artists" are completed** (a record with guests on most songs, filed under its
  own artist in your library): when nothing turns up by the artist, Deezer's "Various Artists" album of that name is
  taken, but only when at least half your songs are on it, so someone's compilation that shares the name isn't.

## 1.5.1 (2026-11-23)

### Fixed
- **Albums by artists credited together are completed again** ("Андрей Макаревич & Папоротник", "A feat. B", "A и
  группа B"): when Deezer has nothing under the whole name, the album is looked for under the first-named artist,
  where Deezer usually has it, so its songs you don't have show (and can be fetched) as on any other album.

## 1.5.0 (2026-11-23)

### New
- **"Sounds like" from the audio itself**, without AudioMuse-AI (`audio_analysis`, on): every song is analysed once
  in the background, after sound levelling and as gently (a minute of it: tempo and beat, brightness, timbre, key,
  dynamics), and Instant Mix (`getSonicSimilarTracks`, `findSonicPath`), song radio (`getSimilarSongs`, blended with
  which artists go together) and the mixes go by how songs sound. AudioMuse-AI still comes first when it's set up.
  A rescan keeps the analysis, a changed file is analysed again, and Podium shows how far it is. The answers are the
  same shape as before; apps need no change.

### Changed
- **Every playlist change is heard live** (`encore.events`' `playlist` event): also when an import fills or makes a
  playlist (and when it's undone), when ListenBrainz's discovery playlists or Spotify sync fill theirs, when "On trial"
  changes, and when a song that was asked for arrives and joins its playlist. As before, only the playlist's owner
  hears.

### Fixed
- **Security:** the `cookie` crate (Podium's sign-in cookie) is updated to 0.18.3 for RUSTSEC-2026-0594 (private
  cookie nonces could repeat in a process that forks; Conductor doesn't, but the fix is in).
- **searchRequestFiles on a read-only server** (and Podium's search) is refused at once with a clear message instead
  of searching Soulseek for files that couldn't be picked there.

## 1.4.0 (2026-11-23)

### New
- **Live news of what you asked for** (`encore.events`' `requests` event): an app with the event stream open hears
  within a few seconds when what its account asked for (`encore.requests`) changes: a song found, its download moving
  on (by 10%), arrived, kept or set aside; an admin hears of any change, Lidarr's albums too. A hint, as the other
  events are: the app fetches the list with getRequests. Nothing is looked at while no stream is open.

## 1.3.0 (2026-11-23)

### New
- **What was asked for, from any app** (`encore.requests`): the songs asked for (hearted, added to a playlist, played
  on trial, in a mix, from ListenBrainz) and Lidarr's albums, as Podium lists them: who asked and why, how it's going
  (searching, queued, downloading with its progress, done, not found, failed, set aside), when, on trial or kept; a
  page at a time, by state. An admin sees all of them and can retry, cancel, set one aside or bring it back, search
  Soulseek in their own words and pick a file; anyone else sees only what they asked for. Tools that read Podium's
  private API for this can use these public calls instead (they won't change under them).

## 1.2.0 (2026-11-23)

### New
- **Live updates** (`encore.events`): an app keeps one event stream open and hears at once what changed for its
  account: a command from your other device, a device starting or stopping a song, a friend in your Jam or adding to
  your playlist, a setting changed on another device, what's playing, the library scan. Encore uses it instead of
  asking every few seconds. Only what the account may see; resumes after a dropped connection; works behind Caddy.
- **Levelling in conversions** (`level_conversions`: off, track or album; off by default), for apps that don't level
  songs themselves (some Subsonic apps, a car stereo): a song converted for one is turned up or down by its
  ReplayGain (the tags', else measured), never so far that its peak passes −1 dB, and sent without ReplayGain tags
  of its own; the answer says so (`X-Levelled: track -6.20 dB`). Levelled and unlevelled copies are cached apart. Apps
  that level themselves (Encore, Symfonium, Feishin, Recital) are left alone unless listed in
  `level_conversions_clients`; a stream of the file itself, and the song's `replayGain`, never change.

### Fixed
- **Converted songs start sooner**: ffmpeg kept a few hundred KB (about 15 s of the song) before it wrote anything,
  so an app waited for that much to be converted before it got its first byte. Now each piece is sent as it's made:
  on a Raspberry Pi 4 core a song starts in 0.9 s instead of 2 s, on a desktop in 0.16 s instead of 0.33.
- **Skipping through songs on a small server**: every song skipped went on being converted to its end, so the one
  you stayed on started late (a Raspberry Pi 4, eight songs skipped a second apart: 4.1 s). A conversion nobody has
  listened to for 3 seconds is now stopped (an app seeking or asking again within that time still follows it):
  0.5 s.

## 1.1.2 (2026-11-23)

### Fixed
- **Albums still completed from a deluxe edition** (for real this time; checked against Deezer itself): an edition
  with two takes of one of your songs counted it twice ("Sticky Fingers (Super Deluxe)" has "Wild Horses (2009 Mix)"
  and "(Acoustic Version)"), so it looked like the better match. Each of your songs now counts once, and both of
  Deezer's searches are always looked at. "Sticky Fingers" shows its 10 songs. Albums are matched again.

## 1.1.1 (2026-11-22)

### Fixed
- **Albums still completed from a bigger edition**: when Deezer's exact search finds only a deluxe edition ("Sticky
  Fingers (Super Deluxe)", 33 songs) and the album itself ("Sticky Fingers (Remastered)", 10) comes up only in its
  plain search, the plain search is now looked at too. Albums matched since 1.1.0 are matched again.

## 1.1.0 (2026-11-22)

### New

- **Sound levelling for every song.** Songs whose files have no ReplayGain tags (most downloads) are measured in the
  background, gently (ffmpeg at the lowest priority, one at a time, never during a scan), and the apps get the
  measured gain as their ReplayGain, so Encore, Symfonium and Feishin play every song at the same loudness. Tags in
  the file always win; a rescan keeps what was measured; a changed file is measured again. Podium shows how far it
  is ("measured 812 of 1676"). Settings: `loudness_analysis` (on), `loudness_threads` (1).
- **Recital and share links level songs too**, with the same gains, never past a song's peak (nothing clips). A
  button beside Recital's volume turns it off.
- **Picking a music folder in your app** (Symfonium, Tempus, Ultrasonic, DSub, Feishin…) now shows only that
  folder's music: `musicFolderId` is used by artists, album lists of every kind, random songs, songs by genre, genre
  counts, starred items and search. A folder that doesn't exist is "not found" (code 70), as in Navidrome.
- **Downloading a whole album** (or an artist) from an app: `download` with an album or artist id sends a zip of the
  original files ("01 Title.flac", each album in its own folder for an artist), made as it's sent. It said "Song
  not found" before.

### Fixed
- **Two apps asking for the same conversion at once** (two devices, an app that asks twice) each started their own
  ffmpeg. The second now follows the one being made, which goes on to the end even when the app that started it
  stops listening.
- **`transcode_cache_mb = 0`**: a very short song could be done converting before it was sent, was removed from the
  cache at once, and the app got "This song can't be transcoded". 0 now means nothing is kept once it's sent; every
  conversion still plays whole.
- **`getPlaylists?username=`** was ignored: an admin now gets that user's playlists, as the Subsonic spec says, and
  anyone else asking for another user's gets an error (code 50).
- **Raw `.aac` files** were labelled `audio/mp4` (that's `.m4a`), so apps and players that go by the type could
  refuse them. They're `audio/aac` now, songs scanned before included; `.m4a` and `.mp4` stay `audio/mp4`.
- **Podcast episodes were never converted**, whatever format or `maxBitRate` the app asked for. A saved episode now
  goes through the same conversion as a song (and the same cache); one that isn't saved still comes straight from
  the podcast's server.
- **An album completed from the wrong edition**: "Sticky Fingers" (10 songs, two of them yours) was filled out with
  the 33-song Super Deluxe edition, because Deezer had only that and a remaster, both counted as "editions" alike.
  The plain album now comes first, then a remaster of it (the same songs), and only then a deluxe edition (unless
  yours is one); albums matched before are matched again.
- **Recording the API contract** (`CONDUCTOR_BLESS=1`) with only some tests running wrote each answer's shape from
  just those tests, so `search3.json` lost fields. Recording now only adds fields; one a whole run never sees is
  listed in `target/tmp/contract-unseen/`, and CI fails on it.
- **Stopping with systemd or `docker stop`** (SIGTERM) killed Conductor at once, in the middle of whatever it was
  doing; only Ctrl-C stopped it cleanly. Both now stop it the same way, as does stopping the Windows service: it
  stops taking new connections, gives songs playing and other requests under way a few seconds to finish, stops its
  background work and closes the database.
- **The Windows service is started again when it fails.** It told Windows it had stopped cleanly (exit code 0) even
  when it failed, so Windows' restart-on-failure never happened. It now reports a failure as one, and the service is
  set to be started again 10 s after a failure, then 30 s, then every minute (`install.ps1` sets this on a service
  installed by 1.0.0 too).
- **`install.ps1 -OpenFirewall` run again** (an upgrade) added another firewall rule each time. It now replaces the
  one it made, so there's one rule, for the port given last.
- **Podium's Settings, saved by two admins at once**, could lose one of the changes, or fail with an error about
  secrets.toml (both saves wrote the same temporary file). Saves now take turns, and config.toml is written whole
  under another name and then put in place, as secrets.toml already was (which stays readable only by Conductor), so
  nothing ever reads half a file.
- **Docker's health check with the address only in config.toml** (Prelude's compose file) asked port 4533, so a
  server listening elsewhere was "unhealthy" for good. The image now checks with `conductor health`, which reads the
  settings as the server does and asks its own address (exit 0 or 1; it opens nothing else).
- **The one-time `/setup` link is no longer written to the logs** (the journal, `docker logs`, conductor.log): its
  token lets whoever has it make the first admin. Conductor still prints it when it runs in a terminal; the logs say
  where to find it, and `conductor setup link` shows it (in Docker: `docker exec conductor conductor setup link`).
- **Removing the Linux package** (.deb, .rpm) left systemd still listing a `conductor.service` whose file was gone,
  until the next reboot or `systemctl daemon-reload`; that's now run on removal. The guide says how to remove the
  `conductor` user and `/var/lib/conductor` by hand, which removing the package keeps on purpose.

## 1.0.0 (2026-11-22)

1.0: from here on, the promises in [docs/STABILITY.md](docs/STABILITY.md) hold. It is 1.0.0-rc.1 with the fixes
from a third full bug hunt (a review of the server's core, its installing and running, and a run of every feature
against a real server):

### Fixed
- **An album downloaded with someone else's tags** (a song from Soulseek whose album artist is made up: "Sticky
  Fingers" by "Champagne Parker") showed only the songs you have, without the ⬇ ones to play or fetch. When the album
  artist finds nothing, the album is now also looked up by the artist all its songs have.
- **Web pages built on Windows**: each page may run only its own script, named by its hash, but a Windows checkout
  gives the pages CRLF line ends and browsers hash scripts with LF, so nothing matched and Podium, setup, Recital and
  the Jam, Chorus and share pages did nothing. Scripts are now hashed as browsers read them, and the pages are checked
  out with LF everywhere.
- **Ogg and Opus conversions** failed ("This song can't be transcoded") for 96 kHz songs, for mono songs at 320k and
  for stereo ones at 32k (Vorbis), and for mono above 256k (Opus). They're now made in stereo (Vorbis at 44.1 kHz,
  48-480 kbps), which every song converts to.
- **A conversion that fails part way** (ffmpeg killed, the disk full) breaks off, instead of being sent as a whole
  song that ends early.
- **Made for you stays the same all day**, also once you play its songs (playing one reshuffled the whole list).
- **Podium's Settings**: a Jam address that isn't one (`jam_listen`) was saved as fine and the server then didn't
  start; it's refused now. A huge `transcode_slots` made the server panic at start (now taken as 1024).
  `trial_hours` and `lidarr_match_ratio` take decimals. Six online-info addresses showed other settings'
  descriptions.
- **Search ignored case only in A-Z**: "кино" didn't find "Кино" (SQLite's LIKE folds only ASCII). `search2`/`search3` and
  the Jam and Chorus guest pages now find Cyrillic, Greek and other names typed in any case.
- **Recital, and the Jam, Chorus and share pages**, showed a broken-image icon (in Chrome, Edge and other Chromium
  browsers) for every song or album without a cover: the server answers "not found" so the page can draw its own
  square, but the pages never did (Jam's fallback picture was itself a broken GIF). They now show a plain square.
- **`conductor restore` into another data folder** (a new computer, a moved folder) put the database there but brought
  back `config.toml` still naming the old folder, so the next start used the old one and the restored library seemed
  gone. The restored settings now keep the data folder the database went to.
- **`conductor --help`**, or a mistyped command, made a database in the default data folder before saying "unknown
  command; see the top of src/main.rs". Now nothing is opened, and the commands are listed.
- **Docs**: the settings reference (also Podium's Settings help) described `deezer_url`, `info_lang`, `wikidata_url`,
  `musicbrainz_url` and `coverart_url` with another setting's text; the `encore.*` specs left out the JSON parameters
  (`state`, `command`, `value`, `login`); FEATURES.md now says `musicFolderId` isn't used (every call covers all folders).
- **Setting up the Linux package's service** (`sudo -u conductor conductor --config /var/lib/conductor/config.toml
  setup`) put the database in the conductor user's `~/.local/share/conductor`, while the service reads
  `/var/lib/conductor`: the admin made in setup wasn't there and couldn't sign in. A new settings file given with
  `--config` now keeps its data beside it (an existing one keeps what it has). If you set it up this way with 1.0.0-rc.1,
  stop the service, move the files from `/var/lib/conductor/.local/share/conductor` into `/var/lib/conductor`, and
  set `data_dir = "/var/lib/conductor"` in its config.toml.
- **A backup from 1.0.0-rc.1** would have been refused by 1.0.0 as "newer than this one": the prerelease was read as 1.0.0.1.
  A prerelease now comes before its release when a backup's version is checked.
- **`conductor restore --force`** of a backup without settings in it (a server set up with environment settings only,
  as in Docker) moved the config.toml in use aside and put nothing back: the server came up without its music
  folders. The settings in use are now only replaced by the backup's own.
- **Commands run with sudo on the Linux package's data** (`sudo conductor --config /var/lib/conductor/config.toml
  restore …`, `setup`, `user add`, …) left the database and key owned by root, and the service, running as the
  conductor user, stopped with "attempt to write a readonly database". What a command run as root makes in a data
  folder that belongs to someone else is now given to that folder's owner.
- **A podcast feed or cover of any size** was read into memory whole, and feeds are read again every 2 hours: a broken
  or hostile feed could run the server out of memory. Feeds stop at 64 MB and covers at 16 MB.
  An episode saved on the server stops at 8 GB (a live stream as an episode filled the disk for an hour), and a
  download that fails no longer leaves its `.part` file behind.
- **Upgrading on Windows with install.ps1** gave the service two seconds to stop before replacing conductor.exe; one
  slower to stop kept the file locked, the copy failed, and the service was left stopped. It now waits for the
  service to stop (only if it runs), tries the copy again for a while, and starts the old version again if it
  still can't.
- **A Soulseek file name with `..` in it** (the name is the peer's) made Conductor look for the finished download
  beside the downloads folder instead of in it, and move a file of that name from there into the music folder.
- **`conductor setup` without a terminal** (`< /dev/null`, a script, a service) asked for the admin's password (or a
  music folder) forever, writing hundreds of MB a second. When its input ends it now stops and points to `--yes`.
- **The Docker image's health check** always asked port 4533: with `-e CONDUCTOR_LISTEN=0.0.0.0:8080` the container
  was "unhealthy" for good. It now asks the port in `CONDUCTOR_LISTEN`. The image's license label also says
  AGPL-3.0-or-later now, as the project does (it said AGPL-3.0-only).
- **Upgrading the Arch package** left the old version running: pacman runs the install script only on a first
  install. An upgrade now restarts a running service, as the .deb and .rpm do.
- **A restore where only the database's journal was left** (`conductor.db-wal` without `conductor.db`, deleted by
  hand) kept that journal, which SQLite would play into the restored database it doesn't belong to. It's moved aside
  with the rest now.
- **The Windows service with settings it can't read** (a typo in config.toml) stopped without writing why anywhere,
  while install.ps1 says to look in conductor.log. The error is now written to conductor.log beside config.toml.
- **A backup stopped halfway** (Conductor stopped or the computer went off during one) left a whole copy of the
  database in `<data>/.backup-…` and an unfinished `.zip.part`, for good. The daily backup now clears ones over an
  hour old.
- **The Arch package's version** left out the prerelease (1.0.0-rc.1 was 1.0.0-1), so pacman would not have replaced
  it with 1.0.0. A prerelease is now spelled the way pacman sorts it (1.0.0rc.1), and CI checks that every installed
  package's version sorts before its release on Debian, Fedora and Arch.
- **SHA256SUMS.txt** named the .deb and .rpm files with the `~` that GitHub turns into `.`; the files are now named as
  published, so `sha256sum -c` finds them.

### New
- `RUST_LOG=conductor::api=debug` logs every Subsonic error the server answers with, and the app that got it.

## 1.0.0-rc.1 (2026-11-22)

### Fixed
- **Podium on a phone**: the username box no longer capitalises the first letter (so signing in failed); a wrong
  password says so instead of "sign in"; the open tab is marked again after switching (it lost its highlight, and
  screen readers which tab was open); labels sit above their boxes.
- **Readable buttons in dark mode** in Podium and setup (white on light blue was 2.3:1, now dark ink at ~8:1); boxes
  named only by their placeholder have that name for screen readers too; the share page has a main landmark.

### Security
- **Every web page runs only its own script** (Content-Security-Policy with the script's hash, instead of allowing any
  inline script), so markup that got into a page some other way (a tag in a song's title, say) can't run.
- **Podium and setup** had no such policy at all; they now also refuse to be shown inside another site's frame (so
  nobody can lay a page over them and have an admin click through) and aren't cached.
- **Podium's sign-in cookie is Secure** when you sign in over HTTPS through a proxy on the server (Prelude's Caddy, a
  Cloudflare Tunnel, Tailscale), so a browser never sends it over plain HTTP.
- Every answer says `nosniff` and `same-origin` referrers; setup also counts requests that came through Cloudflare or
  Tailscale as from elsewhere by their own headers.

### New
- **Linux packages**: .deb (Debian, Ubuntu), .rpm (Fedora, openSUSE) and Arch, for x86-64 and ARM64, with a system
  service that runs as its own user (not started until it's set up). Each is installed and removed again in its
  system on every change.
- **"Made for you" without AudioMuse-AI** (`encore.forYou`, `getForYou`): a mix from the artists you play most and
  those that go with them, about 60% new to you, the same all day and new each day. Encore uses it when the server has
  no AudioMuse-AI.
- **Settings in Podium**: every setting in the settings reference can be changed from the admin page (keys and
  passwords go to secrets.toml and are never shown; a value Conductor can't use isn't saved; a restart uses them).
  Music folders and the data folder stay with `conductor setup`.
- **Conversions are kept** (`<data>/cache/transcode`, `transcode_cache_mb`, 1000 MB): a song converted for an app
  (another format, a lower bitrate) is written to the cache while the app is already sent it, so ffmpeg is done in a
  second or two however slowly the app listens; the same song again comes from the cache, with seeking.
- **ffmpeg can't swamp the server**: `transcode_slots` (half the cores) run at once as a rule; when they're busy a
  song waits half a second, then starts anyway, up to four times as many; ffmpeg runs at a lower priority than
  everything else. Measured: 64 apps converting at once used every core and 64 ffmpegs (~3 GB) before; now at most
  the limit, the other services and the API stay quick, and nobody waits seconds while it's light.

## 0.5.1 (2026-11-22)

### Fixed
- **Security:** the SQLite built into Conductor had a vulnerability (CVE-2026-119375, RUSTSEC-2026-0459). It's the
  fixed one now (sqlx 0.9, libsqlite3-sys 0.40). Every place that builds SQL as it runs was checked again.
- The API's shapes are recorded and checked (docs/api/), with a spec for each of Conductor's own extensions; the list
  of extensions no longer names calls that don't exist.

## 0.5.0 (2026-11-22)

### New
- **Sounds like, without AI**: song radio, similar songs and similar artists are worked out from your library and what
  you play (played together, genres and their words, the script of names and titles, era), so they stay close
  without AudioMuse-AI or any online service. On a real library, radio after a Russian rock song now stays with
  Russian rock instead of wandering off after two songs.

### Fixed
- Related artists from Deezer were only looked up with downloads on; they're used with online info too.
- Genres written with "|" between them ("Rock | Blues | Hard Rock") are split like the others.

## 0.4.0 (2026-11-22)

### New
- **Scrobbling for every user**: everyone links their own ListenBrainz and Last.fm in Encore; plays go to each, and
  ones a service missed are sent later, in order. (Before, only the owner's plays went to ListenBrainz.)
- **A picture for albums without a cover** for apps other than Encore, as Navidrome sends, instead of "not found".
- **Conductor on your domain** (`conductor setup domain`): HTTPS on your own domain with Caddy, a Cloudflare Tunnel,
  or Tailscale Funnel, each set up for you.
- **Prelude finds your music**: it looks at the computer's drives and the music on them, and offers the folder with
  the most songs, or a new one on the drive with the most room (with the drive guard on a USB drive).
- **Prelude sets up the whole music lab for you** in one Docker folder: the downloader (optionally inside a VPN with
  a kill switch), Lidarr, AudioMuse-AI, Pitch and Metronome, and only with AI on, Ollama and Interlude's voice. Each
  one's address and keys go into Conductor's settings by themselves. Works on SELinux systems (Fedora, RHEL).
- **Downloads are optional**: without a downloader, songs you don't have aren't shown.
- **Linux ARM64** downloads and a **Docker image** (`ghcr.io/d-safro/conductor`, x86-64 and ARM64).
- **Backups**: one a day by itself, `conductor backup` and `conductor restore`.
- **Shares**, **user management** and **avatars** over the Subsonic API; the **index-based play queue**.
- **Every setting from the environment** (`CONDUCTOR_<NAME>`); a settings reference and a user guide.
- **Works with web apps** on other addresses (CORS), such as Feishin's web version.
- OpenSubsonic's song and album fields are always there, as apps expect.

### Faster
- With 100,000 songs: fetching the whole library (Symfonium and others) ~10 s instead of 2½ minutes; stars, genres
  and searches 5-100× quicker; first scan ~10 s, ~75 MB of memory.

### Fixed
- Setting up a new server with an export to bring in (`--transpose`, or typed in Prelude): the songs were matched
  before the music was scanned, so none matched, and with `--yes` nothing came in at all. The music is scanned
  first now, and an export you name is brought in unless you say no.
- Setting up next to another Conductor: the Jam listener's port (4535) was taken, and Jam and share links quietly
  didn't work. Prelude picks a free port near it and says so.
- MP3s whose Cyrillic tags were written as Windows-1251 but marked Latin-1 showed garbled names ("Àêâàðèóì" for
  «Аквариум»), and the same for UTF-8 tags marked Latin-1 ("ÐÐ½Ð´ÑÐµÐ¹" for «Андрей»); they're read right now, songs
  already scanned too (read again once). Western accents stay.
- Plays an app hands in together (made offline) are sent to ListenBrainz and Last.fm in order, one after another.
- A ListenBrainz token that ListenBrainz stops accepting is shown as needing a new link, as Last.fm's are.
- Plays waiting to be sent again: one user's long wait (500 or more, their service turning them away for now) no
  longer keeps everyone else's waiting plays from being sent.
- Podcasts: changes are for admins, and feeds can't reach your own network (`podcast_local` allows it).
- A smart playlist could read someone else's private playlist.
- Phone sign-in codes and wrong passwords are limited per address.
- "What's playing?" failed for every recording from an Android phone (M4A through a pipe).
- AudioMuse was given songs you don't have to analyse.
- A service's account (AudioMuse's) stopped the first admin from being made.
- Interlude's voice failed while it was still downloading.
- An export with a certain kind of date crashed the import.
- `getUser` answered for any name.
- Prelude's domain step: with Conductor on one of the computer's addresses (not 0.0.0.0), "only Caddy reaches it"
  moved Conductor to 127.0.0.1 after the Caddyfile was written, so Caddy pointed at nothing. Run again, it no longer
  moves Conductor back to 127.0.0.1 unasked; an email that isn't one is no longer written into the Caddyfile.
- A better copy swapped in for a song with another file type (FLAC for an MP3) could leave the song twice in the
  library: the old file went only after scans were let run again.
- Prelude's look at the drives: music found on a slow drive just as its time ran out was left out as empty; on
  Windows a music folder on a USB drive wasn't seen as on that drive (no drive guard offered); `--music auto` in a
  terminal, then "Type a path", offered "auto" as the folder.
- Prelude's import step stopped with an error (pointing at a `--replace` it doesn't have) when given a Navidrome
  database on a server already in use; it now asks before replacing, and with `--yes` leaves things as they are.
- Choosing Tailscale Funnel in Prelude's domain step left Caddy or the Cloudflare Tunnel set up before in place,
  still opening Conductor on its old name; they're now offered to be taken out, as switching between those two does.
- A downloaded song filed over an hour before was given up on ("not found", the hearts and playlists it was for
  never applied) while a long scan of the library was running, though its file was there.

## 0.2.1 (2026-11-22)
- Moving from Navidrome keeps your password.

## 0.2.0 (2026-11-22)
The first release as Conductor (it was Maestro): Prelude, the setup wizard, with a VPN for downloads; Recital, the
web player; Transpose, imports from Spotify, Apple Music, YouTube Music, Last.fm, ListenBrainz, Deezer and playlist
files; better copies of downloads; picking files by hand; artist bios; Encore 1.9 and 1.10's features; Windows
service; 17 fixes from a full review.

## 0.1.0-rc1
The first test version, as Maestro: a Subsonic server for Encore, standing in for Navidrome and music-lookup.
