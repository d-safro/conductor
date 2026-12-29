#!/usr/bin/env python3
"""Writes docs/api/<extension>.md, the spec of each of Conductor's own API extensions (the `encore.*` ones in
getOpenSubsonicExtensions), from three places:
  - what each extension is for and notes on its calls: EXTENSIONS below (edit here, not in the .md files);
  - each call's parameters: read from its handler in src/ (c.p.req = required; c.p.get / int / bool / all = optional);
  - every field of each call's answer, with its types: docs/api/shapes/<call>.json (recorded by the tests).

    python3 tools/api_docs.py          write them
    python3 tools/api_docs.py --check  fail if one isn't up to date (CI)
"""
import json, os, re, sys

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
SHAPES = os.path.join(ROOT, "docs", "api", "shapes")

# extension: (what it is, [(call, note)], extra text)
EXTENSIONS = {
    "encore.devices": ("Your devices see each other, and one can play on another (remote control). Each device says "
                       "hello and its state; the others list them and send commands, which the device picks up by "
                       "polling (a long-poll).",
                       [("deviceHello", "A device announces itself (and is listed for a while after)."),
                        ("deviceState", "What it's playing, and where."),
                        ("deviceList", "Your devices, the others' state."),
                        ("deviceCommand", "Send a command (play, pause, next, seek, volume…) to a device."),
                        ("devicePoll", "Wait for commands for this device (answers at once when one comes). `ack`: the "
                         "`seq` of the last one done; those up to it are dropped, so ask again with it soon after. "
                         "Numbers only go up (they start from the clock), also when the server restarts."),
                        ("deviceBye", "The device goes away.")], ""),
    "encore.sync": ("Settings and small lists kept the same on all your devices: newest change wins, sets merge.",
                    [("syncGet", "What's stored, with when each part changed."), ("syncSet", "Store a part.")], ""),
    "encore.pairing": ("Sign in on a new device with a code shown on it, approved on a device that's signed in. "
                       "pairStart and pairPoll need no login (the new device has none yet); at most 5 codes wait from "
                       "one address.",
                       [("pairStart", "The new device gets a code to show, and a token to poll with."),
                        ("pairPoll", "Wait for the approval: waiting, then done with the login."),
                        ("pairApprove", "A signed-in device approves the code, handing over a login.")], ""),
    "encore.jam": ("Ensemble: listen together. The host starts a Jam; guests open a link on the separate Jam "
                   "listener (`jam_listen`, `jam_public_url`), search, add and reorder songs. From version 2 they can "
                   "also hear the music on their own devices, in time with the host.",
                   [("jamStart", "Start one; its link and token. `listen` (true / false): guests may hear the music "
                     "on their own devices. Asked again by the host, it's the same Jam, with `listen` changed. "
                     "`id`: the device (as in deviceHello), said with every call about the Jam except jamTime. An "
                     "account has one Jam: started on another of its devices, it goes on there with the same link, "
                     "and the device it was on gets error 70. `token`: about the Jam this device has; it never takes "
                     "one over (error 70 if it's over here). Without `id`, it's refused while a device that said its own has "
                     "it on."),
                    ("jamTime", "The server's clock (`now`, ms), for the playhead. Asked a few times; the answer "
                     "that came back fastest is the one to keep (half its round trip is the most it's wrong by)."),
                    ("jamState", "The host's queue and position, sent for the guests. For listening along it "
                     "carries the playhead, `play`: `id` (the song), `positionMs`, `at` (the server's time that "
                     "position was true, by jamTime's clock), `playing`, `durationMs` and `n` (goes up with every "
                     "change: one said before what the server has, by both `n` and `at`, is left out); and `listen` again, so a restarted server knows."),
                    ("jamPoll", "Wait for what guests did. With `people` (the `peopleRev` of an earlier answer), "
                     "the wait also ends when the people change: who is here, who listens, and where each is "
                     "(`state` here / playing / buffering / paused, the song's `id`, `positionMs` at the server's "
                     "time `at`, and `diffMs`, how far from the host they measured themselves)."),
                    ("jamEnd", "End it: the link stops working.")],
                   "Guests, on the Jam listener (no login, the link is the key; each limited per address, and per guest by "
                   "the id their page gives itself, `g`): "
                   "`GET /jam/<token>/state` (also `listen`, `now`, `rev` and `people`), `GET /jam/<token>/time`, "
                   "`GET /jam/<token>/events` (server-sent events: `state`, the same answer again whenever it "
                   "changes; `ended`), `GET /jam/<token>/stream/<id>` (the file of the playing song, one of the "
                   "next 5 or the last 3, with Range; 403 while `listen` is off, 404 for any other song) and "
                   "`POST /jam/<token>/here` (`g`, `n`, `id`, `positionMs`, `at`, `state` playing / buffering / "
                   "paused / off, `diffMs`: where this guest is, every 5 s; not said for 15 s, they're only here)."),
    "encore.stats": ("Listening stats from your plays, and the real folders.",
                     [("getListeningStats", "period = week | month | year | all, offset back in time; minutes, "
                       "plays, top songs, artists, albums, genres, by day and hour (local time)."),
                      ("getFolder", "A folder of the music as it is on disk.")], ""),
    "encore.review": ("Curtain Call: the year or month in review.",
                      [("getListeningReview", "period = year | month, offset back in time: top fives, genres, "
                        "first song, longest streak, peak hour, discoveries.")], ""),
    "encore.catalog": ("Stagehand: songs you don't have, from Deezer, marked ⬇ / ⏳ / ✕. They appear in search3, "
                       "getAlbum and getArtist answers with `dz-…` ids (accepted everywhere an id is); hearting or "
                       "adding one asks for it. Only with a downloader (or `catalog = true`). A library album's list from Deezer is looked up once and kept; a ⬇ song from it is filed into that album when it's downloaded (tagged with the album's name, artist, year, genre, disc and track).",
                       [("lookupSongs", "Where songs asked for are (status, and the song id once here); "
                         "fetch=true asks for them, at most 100 new ones a call (the rest aren't in the answer: ask "
                         "about them again; up to 1.15, no song after the 100th was, new or not). `ahead` (one or two ids: the songs that play next in the app's "
                         "queue) gets them ready to play at once now, from YouTube Music, so they start with no wait "
                         "when their turn comes; nothing is kept or asked for by it, and a song YouTube Music doesn't "
                         "have gets no `instant` until someone listens to it (Conductor 1.15)."),
                        ("getDiscoveries", "Songs you might like that you don't have."),
                        ("getSongDiscoveries", "The same, around one song.")],
                       "- Playing one before it's here (`stream` with its `dz-t-…` id): your copy once it has arrived. "
                       "Until then, with `instant_play`, the whole song at once from YouTube Music, sent as it's "
                       "downloaded (its own format, Opus or AAC; `format` and `maxBitRate` don't apply; byte ranges "
                       "do). Where that can't be (it's off, YouTube Music doesn't have the song, the VPN is down), "
                       "Deezer's 30-second preview. With `slskd_incomplete` set, a song being downloaded from "
                       "Soulseek is sent the same way from what has arrived of it (FLAC, MP3: the file as it is), "
                       "as soon as its download begins; so is a song's file from a torrent, where Prowlarr and "
                       "qBittorrent are set.\n"
                       "- `hold=true`: for an app that waits for the song itself, ten seconds of silence instead of "
                       "the song or the preview. `hold=true&instant=true`: the song at once when it can be had, else "
                       "the silence.\n"
                       "- `lookupSongs.instant`: songs play at once right now. A song's own `instant`, once someone "
                       "asked to hear it: `finding` (looked for on YouTube Music), `playing` (its stream has the "
                       "song), `failed` (it can't be played at once: wait for `status` to be `ready`). `failed` can "
                       "become `playing` later (a Soulseek download that began): the stream has the song from then "
                       "on, and an app that was sent silence asks for it again.\n"),
    "encore.sonic": ("Sound-alikes: AudioMuse-AI's when it's set up, else from Conductor's own analysis of the audio "
                     "(`audio_analysis`; \"not available\" for a song not analysed yet), and Encore's own AudioMuse "
                     "calls passed through (`/rest/audiomuse/<endpoint>`, an allow-list, read-only; the login is "
                     "never passed on).",
                     [("getSonicSimilarTracks", "Songs that sound like this one."),
                      ("findSonicPath", "A path of songs from one to another.")], ""),
    "encore.collabPlaylists": ("Chorus: friends add songs to your playlist through a link on the Jam listener "
                               "(`/jam/pl/<token>`); they can take out only their own. Links last 30 days, and "
                               "take 500 songs from friends, however long the playlist is.",
                               [("playlistShareStart", "A link for a playlist."), ("playlistShareEnd", "Stop it."),
                                ("playlistShares", "Your playlists' links.")], ""),
    "encore.mixes": ("Repertoire: your mixes, as real playlists, per user: Discover Weekly, Release Radar, Daily Mix "
                     "1–6, Daylist.",
                     [("getMixes", "Which kinds are on, and their playlists."),
                      ("setMix", "kind, enabled: turn one on (made at once) or off (its playlists go)."),
                      ("refreshMix", "kind: make it again now.")], ""),
    "encore.concerts": ("Marquee: upcoming shows of the artists you play and follow, near the town set in Encore.",
                        [("getConcerts", "The shows found."), ("refreshConcerts", "Look again now.")], ""),
    "encore.lyricsTranslation": ("Libretto: lyrics translated or romanized line by line by a local Ollama "
                                 "(`ollama_url`). Answers \"ai-off\" without one.",
                                 [("translateLyrics", "id, lang, mode = translate | romanize, line (each line).")], ""),
    "encore.dj": ("Interlude: a line or two about the next song, written by Ollama and read by Piper. Answers "
                  "\"ai-off\" without them.",
                  [("getDjLine", "next, prev, lang: the line, its id and length."),
                   ("djAudio", "id: the line read aloud (WAV; a file, so no answer shape).")], ""),
    "encore.import": ("Transpose: bring in liked songs, playlists, plays and more from other services' exports or "
                      "accounts. You see what would change first; each import can be undone.",
                      [("importUpload", "POST, the export as the body, name = its file name (no answer shape "
                        "recorded: see getImport)."),
                       ("importOnline", "source = spotify | lastfm | deezer, account: read from the service."),
                       ("importLink", "url: a playlist's or album's link as Share gives it (Spotify, Apple Music, "
                        "Deezer, TIDAL; a Deezer profile's), read from that service. It waits at its preview like "
                        "the others; start = true brings it in at once (askMissing, keepSynced as for startImport). "
                        "A playlist remembers its link: the same link updates the playlist it made. Version 2."),
                       ("getImports", "Your imports."), ("getImport", "id: one, with its report."),
                       ("startImport", "id, kinds, askMissing (a number, or all), keepSynced (a linked playlist is "
                        "read again every `link_sync_hours`): bring it in."),
                       ("undoImport", "id: take it back."),
                       ("deleteImport", "id: forget it."),
                       ("getLinkedPlaylists", "Your playlists that came from a link (id: only that playlist), each "
                        "with where from, how many songs it has there and here, and how many are on their way; the "
                        "services whose links this server reads (ready, or a note saying what's missing); canAsk: "
                        "songs you don't have can be asked for. `synced`: when it was last read, in milliseconds. "
                        "Version 2."),
                       ("updateLinkedPlaylist", "id (the playlist), keepSynced: keep it up to date, or stop; sync = "
                        "true: read it again now (the import doing it is in the answer). Version 2."),
                       ("unlinkPlaylist", "id: forget where the playlist came from (it stays as it is). Version 2.")],
                      ""),
    "encore.songId": ("Pitch: what's playing? A short recording is matched against your own library "
                      "(`songid_url`).", [("identifySong", "POST, the recording as the body.")], ""),
    "encore.automix": ("Automix: each song's intro, outro and tempo, from the mix analyzer (`mixinfo_dir`).",
                       [("getMixInfo", "id (again for more).")], ""),
    "encore.scrobbling": ("Each user's own ListenBrainz and Last.fm. Tokens and session keys are stored encrypted; "
                          "send the ListenBrainz token as a form POST, not in the address.",
                          [("getScrobbling", "What's linked."),
                           ("setListenBrainz", "token (empty: unlink); checked with ListenBrainz."),
                           ("lastfmLinkStart", "The page to approve on, and the token to finish with (needs "
                            "`lastfm_api_key` and `lastfm_secret`)."),
                           ("lastfmLinkFinish", "token: waiting | linked | expired. Ask every few seconds while "
                            "waiting; only the user who started can finish."),
                           ("lastfmUnlink", "Unlink Last.fm.")], ""),
    "encore.forYou": ("\"Made for you\" without AudioMuse-AI: a mix from the artists you play most and the artists "
                      "that go with them (Conductor's own \"sounds like\"), about 60% artists new to you and 40% your "
                      "favourites' songs you haven't played in two weeks; the same artist never twice in a row. The same "
                      "all day (made at the first ask of the day and kept, also as you play its songs), a new one each "
                      "day. Empty until something has been played or hearted.",
                      [("getForYou", "count (default 50, at most 200): the start of the day's mix.")], ""),
    "encore.events": ("Live updates: one stream of server-sent events (`text/event-stream`) instead of long-polls "
                      "and timers. Each event is a small hint (what changed, not the thing itself): the app fetches it "
                      "with the calls it already has. Only what the signed-in account may see: its own devices, "
                      "commands, sync, playlists, Jam and requests; now playing, the scan and people's pictures and names, "
                      "which everyone sees.",
                      [("eventStream", "GET (or a form POST, to keep the login out of the address). `id`: this "
                        "device's id (then `command` events are only its own, and the stream keeps it listed as "
                        "online, as devicePoll does). `lastEventId` or the `Last-Event-ID` header: resume after it.")],
                      "- The answer is `text/event-stream`: `retry: 5000`, then `id:`, `event:` and one `data:` line of "
                      "JSON per event. First always `hello`; then `resync` when a resume can't be honoured (an id "
                      "older than the 512 events kept, from before the server restarted, or 32+ events at once): "
                      "fetch everything anew.\n"
                      "- `devices` (`device`: which one said hello, changed or left: deviceList / devicePoll), "
                      "`command` (`device`, `seq`: a command waits; take it with devicePoll), `jam` (a guest did "
                      "something or came: jamPoll), `sync` (`key`, `by`, `at`: syncGet), `nowPlaying` "
                      "(getNowPlaying), `scan` (`state` started / progress / finished, `scanning`, `count`), "
                      "`playlist` (`id`, `deleted`: one of yours, changed by an app, a friend, an import or its undo, "
                      "ListenBrainz or Spotify sync, On trial, a mix, or a song that arrived for it), `requests` (what you asked for changed: a song "
                      "found, its download's progress by 10%, arrived, kept; an admin hears of any change, Lidarr's "
                      "albums too: getRequests; looked at every 3 s, so at most that often), `songsRemoved` (`ids`: "
                      "songs an admin removed for good; drop your downloads of them and take them out of the queue), "
                      "`songsChanged` (`ids`: songs whose details an admin fixed, encore.tags; read them again), "
                      "`library` (your own library changed: list it again), `profile` (`username`: someone's "
                      "picture or name changed, encore.account; everyone signed in hears it).\n"
                      "- A keep-alive comment (`: keep-alive`, with the newest `id:`) every 20 s, so proxies keep "
                      "the stream open. Behind Caddy nothing is needed (it doesn't hold back event streams); nginx "
                      "is told by `X-Accel-Buffering: no`.\n"
                      "- At most 20 streams per account (another answers HTTP 429); a new stream from the same `id` "
                      "replaces the older one. A stream that doesn't read what it's sent is closed, not buffered. A "
                      "changed password or a deleted API key ends it within a keep-alive.\n"
                      "- The event fields are below, under each event's name.\n"),
    "encore.removeSongs": ("Take songs out of every library for good (admins only). Ask what would go first, show "
                           "it and ask the user; then remove exactly those songs.",
                           [("getSongRemoval", "Admins. `id` (repeat it): each song and its other copies (the same "
                             "title by the same artist, as long within 3 s, in any library), with each one's library, "
                             "file and size."),
                            ("removeSongs", "Admins. `id` (repeat it), `confirm=permanently` (required): delete these "
                             "songs' files (and a `.lrc` beside one), take them out of every playlist and play queue, "
                             "and set a song Conductor downloaded aside so it isn't fetched again. `removed` and "
                             "`failed` (ids). Every app hears `songsRemoved`.")],
                           "- Nothing is deleted unless every song given can be (its drive connected; not when the "
                           "server is read-only).\n"
                           "- A song kept in a Lidarr album folder may be fetched again by Lidarr if it then wants the "
                           "album.\n"),
    "encore.search": ("Search that forgives, and songs found by their lyrics. `search3` and `search2` (every app's "
                      "search) match the library's names folded: lower case, no accents, no punctuation (\"beyonce\" "
                      "finds Beyoncé, \"acdc\" AC/DC, \"dont\" Don't). A word that's nowhere in the library is taken "
                      "as misspelt and the nearest words stand in for it (one slip for 4 or 5 letters, two from 6); "
                      "when nothing has every word, one of three or more may be missing. The best match comes first: "
                      "a whole word before the start of one before the middle of one, the title before the artist "
                      "before the album, an exact title first, then what you play most.",
                      [("searchLyrics", "`query`: the songs whose lyrics have these words, each with the `line` (or "
                        "two lines in a row) where. The words in a row first, then all of them anywhere; misspelt "
                        "words are corrected against the words of the lyrics, the last word counts as far as it's "
                        "typed, and when no song has all of four or more words, all but one. `count` (default 20, at "
                        "most 100), `offset`, `musicFolderId`.")],
                      "- Filters in a `search3` / `search2` query: `artist:` `album:` `title:` `genre:` (a word, or "
                      "more in quotes: `artist:\"pink floyd\"`), `year:` (`year:1999`, `year:1990-1999`, `year:90s`), "
                      "and `lyrics:` (everything after it, or what's in quotes) for songs by their words. A "
                      "\"phrase in quotes\" must be there as written. Filters work alone too (`genre:jazz year:1959`); "
                      "albums and artists are left out when a filter says nothing about them.\n"
                      "- When no song's names match as typed, `search3` / `search2` also give the songs whose lyrics "
                      "have the words (after the songs whose names are near), so any app finds a song by a line of "
                      "it. `lyrics=false` leaves them out, for an app that shows `searchLyrics` itself.\n"
                      "- An empty query (or `\"\"`) still lists the whole library in name order, a page at a time.\n"
                      "- The lyrics searched are the ones in your files (tags, a `.lrc` beside the song) and the ones "
                      "looked up online; with `lyrics_fetch_all` (and `lyrics_online`) the songs that have none are "
                      "looked up in the background, the most played first, so every song can be found by its words.\n"),
    "encore.library": ("A library for each account, over one set of files. An account either shares the server's "
                       "library (every account made before 1.11, and any made without `ownLibrary`) or has its own: "
                       "only the songs it added. Nothing is copied: a song is one file, in as many libraries as have "
                       "it. A library is what's listed, not what can be played: any id still plays, and playlists "
                       "keep every song.",
                       [("getLibrary", "Yours: `own` (your own, or the shared one), how many songs, albums and "
                         "artists it lists, and how many songs the server has."),
                        ("addToLibrary", "`id` (repeat it): songs, or an album's or artist's id for all their songs, "
                         "into your library. `added`: how many were new to it."),
                        ("removeFromLibrary", "`id` (repeat it; songs, albums, artists): out of your library, their "
                         "hearts with them. The files stay (only an admin deletes a song, with `removeSongs`), and "
                         "your playlists keep them. `removed`; `shared`: songs of the shared library, which an "
                         "account sharing it can't take out."),
                        ("setLibrary", "`own` = true | false: have your own library, or share the server's. Going "
                         "to your own, `start` = `shared` (the default: it begins as the shared library is now, so "
                         "nothing disappears) or `mine` (only what you hearted, rated 4 or 5, or have in a playlist "
                         "of yours). `username`: someone else's (admins).")],
                       "- In every answer with songs, albums or artists (search, lists, getAlbum, playlists, the "
                       "queue…), one that's on the server and not in your library has `inLibrary: false`; the field "
                       "is left out for what's yours. An album or artist is yours when a song of it is.\n"
                       "- Lists, genres, random songs, mixes, radio and smart playlists give your library. "
                       "`search3` / `search2` with words give your library's matches first, then the rest of the "
                       "server's (flagged), so anything can be found and added; an empty query lists your library "
                       "only (what an app copies).\n"
                       "- `library=server` on a list or search call (`search3`, `getAlbumList2`, `getArtists`, "
                       "`getRandomSongs`, `getSongsByGenre`, `getAlbum`, `getArtist`…) gives the whole server "
                       "instead, flagged the same way: a \"browse the server\" view.\n"
                       "- `getAlbum` / `getArtist` give the songs / albums of it you have (counts and duration to "
                       "match); when you have none of it, all of it, flagged.\n"
                       "- A song joins your own library when you heart it, rate it 4 or 5, heart its album, put it "
                       "in a playlist of yours, or ask for it (a ⬇ song you hearted or added arrives in it). Taking "
                       "the heart off doesn't take it out.\n"
                       "- A song fetched only for accounts with their own library is theirs alone (it isn't added "
                       "to the shared library); an account sharing the library gets it with `addToLibrary`. Files "
                       "copied into the music folders, Lidarr's albums and what accounts sharing the library ask "
                       "for are the shared library.\n"
                       "- `getUser` / `getUsers` say `ownLibrary`; `createUser` and `updateUser` take `ownLibrary` "
                       "(`updateUser` also `libraryStart` = `shared` | `mine`). An account made without it shares "
                       "the library, as accounts always did.\n"
                       "- The `library` event (`encore.events`) tells your devices when your library changed.\n"),
    "encore.requests": ("The songs asked for (Stagehand: hearted or added ⬇ songs, synced playlists; Audition: songs "
                        "played on trial; Repertoire's mixes; ListenBrainz discoveries) and the albums Lidarr wants, "
                        "and how getting each is going, as Podium's admin page shows them. An admin sees all of them "
                        "and can act on them; anyone else sees only what they asked for (their hearts, playlists, "
                        "trials and mixes), with only their own name, no Lidarr albums, peers or files, and no actions. "
                        "Songs come from Soulseek, YouTube Music and TIDAL, whichever the server has turned on: "
                        "`sources` lists them in the order they're asked (soulseek, youtube, tidal), and each "
                        "request's `source` says where its file is from (\"\" while it's still looked for).",
                        [("getRequests", "Newest first (songs by when they were asked for, or, with `state=done` alone, by "
                          "when they arrived; Lidarr albums by their last search or download). `state`: only these (repeat it, or comma-separate): searching, queued, "
                          "downloading, done, notfound, failed, setAside. `type`: song or album. `username`: only what "
                          "this user asked for (an admin; anyone else only their own). `offset`, `count` (default 50, "
                          "at most 500, 0 for the counts alone). `counts` and `onTrial` are of everything the filters "
                          "but `state` leave, `total` of what `state` leaves too."),
                         ("retryRequest", "Admins. `id`: look again from the start (any file, any peer; a Lidarr "
                          "album: any folder). The request as listed."),
                         ("cancelRequest", "Admins. `id`: stop asking for a song that isn't here yet."),
                         ("setRequestAside", "Admins. `id`, `aside` (default true): set a song that's being looked "
                          "for or wasn't found aside (no more automatic searches), or bring it back (false). The "
                          "request as listed."),
                         ("searchRequestFiles", "Admins. `id`, `query` (at least 3 letters; by default the request's "
                          "own `query`): search Soulseek your own way. Every audio file found, the likeliest first (at "
                          "most 120 of `total`), with what fits: `match` (what the automatic search would take), "
                          "`titleOk`, `artistOk`, `sameAlbum`. Waits for the search (10–40 s; one at a time). Refused on a "
                          "read-only server (nothing found could be picked)."),
                         ("pickRequestFile", "Admins. `id`, `user`, `file`, `size` (a search result's `user`, "
                          "`filename` and `size`): download that file for a song waiting for one (searching, not "
                          "found, failed or set aside); it's filed, scanned and hearted / added like any download. "
                          "The request as listed."),
                         ("matchRequest", "`id`, `songId` (a song in the library): \"I already have it\". An admin: "
                          "the request is done with that song, for keeps, and it's hearted / added to their playlists "
                          "for everyone who asked. Anyone else: only for what they asked for themselves (their heart, "
                          "their playlists); the others who asked go on waiting. Nothing is downloaded, and a "
                          "download on its way is left alone. Version 2."),
                         ("uploadRequestFile", "Admins. `POST`, the audio file as the body, with `id` and `name` (its "
                          "file name, for the format) as query parameters: a file of your own for a song that's "
                          "waiting for one. It's checked (it must be audio), tagged with what was asked for, filed, "
                          "added to the library at once and hearted / added like any download. The request as listed. "
                          "Version 2.")],
                        "- `id` is a song's `dz-t-…` id (the one `lookupSongs` and the ⬇ songs have) or `lidarr-<n>` "
                        "for a Lidarr album.\n"
                        "- `state`: `searching` (being looked for), `queued` (a file is chosen; waiting for the peer: "
                        "`transfer` is slskd's word for it), `downloading` (`progress` 0–100), `done` (filed; `songId` "
                        "once the scan has it), `notfound` (Soulseek didn't have it), `failed` (it was found, but no "
                        "one sent it; a Lidarr album that wouldn't import), `setAside` (by an admin). A song that's "
                        "here and has a better copy on its way (`upgrading`) is `queued` or `downloading` and has its "
                        "`songId`.\n"
                        "- `reasons`: why it was asked for: `heart`, `playlist`, `trial` (played, queued or picked by "
                        "autoplay: on trial, deleted unless kept), `mix` (one of Repertoire's mixes: `mix` says which), "
                        "`discovery` (a ListenBrainz playlist), `lidarr`; `users`: who asked. `trial` / `kept`: on "
                        "trial now, or for keeps; `folder`: Songs, Trial or Discovery.\n"
                        "- `actions`: what the caller may do with it now (`retry`, `cancel`, `setAside`, `bringBack`, "
                        "`search`, `pick`, and from version 2 `upload`: uploadRequestFile takes a file for it); always "
                        "empty for anyone but an admin. `canPick`: Soulseek can be searched "
                        "(slskd set up, not read-only). `canMatch` (version 2): the caller may say which song in the "
                        "library it is (matchRequest); false for Lidarr's albums. Admins also get `from` (the peer), "
                        "`file` and `path` (where it was filed).\n"
                        "- Errors: an action by anyone but an admin, or another user's list, is code 50; an unknown "
                        "`id` or `username` 70; an action that doesn't apply now (it's here, it isn't set aside, it "
                        "isn't waiting for a file, Soulseek can't be searched, the file sent isn't audio) code 0 with why.\n"),
    "encore.tags": ("Fix a song's details by hand: title, artist, album, album artist, track, disc, year, genre. "
                    "With suggested fixes (the song as it was asked for, Deezer, MusicBrainz, the file's name, the "
                    "rest of the library), undo, and the list of songs whose details look wrong. Admins only: the "
                    "files are everyone's.",
                    [("getSongTags", "`id` (required): the song's `tags` as they are (a detail it doesn't have is "
                      "left out), its `path` in `library`, the other songs on its album (`albumSongs`), what looks "
                      "wrong (`problems`), and whether it was changed here: `edited`, `inFile` (the change is in "
                      "the file itself), `canUndo`, with `before` (the details undo would bring back)."),
                     ("getTagSuggestions", "`id` (required), `query`: suggested details for the song, the likeliest "
                      "first. Each has its `source` (`request`: what was asked for when it was downloaded; `deezer`; "
                      "`musicbrainz`; `tidy`: Conductor's own rules; `library`: how the rest of the library spells "
                      "it; `file`: the file's name and folders), a `name` to show, `confidence` (0-100), the whole "
                      "`tags` it would give and `changes` (the fields that would differ; never empty). `query`: look "
                      "the song up by these words instead of its own details (they may be the wrong ones). `online` "
                      "false: `tags_online` is off, so only what Conductor can tell by itself; `sources`: who was "
                      "asked."),
                     ("setSongTags", "`id` (required), then any of `title`, `artist`, `album`, `albumArtist`, "
                      "`track`, `disc`, `year`, `genre`: only the fields sent change, and one sent empty is taken "
                      "out (not the title or the artist). `wholeAlbum=true`: the album's name, album artist, year "
                      "and genre go on every song of the album (the album keeps its id, so hearts and ratings "
                      "stay). The song as getSongTags gives it, with `changed` (songs changed) and `keptOnServer` "
                      "(of those, the ones whose file couldn't be written: `note` says why)."),
                     ("undoSongTags", "`id` (required): take back what was changed here; the details are what the "
                      "file said before the first change. The song as getSongTags gives it."),
                     ("getTagProblems", "The songs whose details look wrong, the gravest first, each with `problems` "
                      "and the `fix` Conductor's rules would make (send it to setSongTags as it is; empty when the "
                      "rules have none). `kind`: only these (`noTitle`, `noArtist`, `garbled`, `artistInTitle`, "
                      "`numberInTitle`, `junk`, `spelling`, `noAlbum`). `offset`, `count` (default 50, at most 500, "
                      "0 for the counts alone). `ignored=true`: the ones set aside instead. `counts` is of every "
                      "kind, whatever `kind` says."),
                     ("ignoreTagProblems", "`id` (repeat it), `ignore` (default true): these songs are fine the way "
                      "they are, so getTagProblems leaves them out; false brings them back.")],
                    "- The change is written into the file's own tags, so every app and a rescan see it. When the "
                    "file can't be written (a read-only server or library, a format that takes no tags) it's kept "
                    "on the server and laid over what the file says at every scan (`keptOnServer`, `inFile` false).\n"
                    "- A song's id stays what it was (it's of the file, not of its details); its album and artist "
                    "ids follow the new names, except with `wholeAlbum`, where the album keeps its id.\n"
                    "- Every app hears `songsChanged` (`ids`) on the event stream after a change or an undo.\n"
                    "- `problems`: `noTitle` (none, or only the file's name), `noArtist` (none, or \"Unknown\"), `garbled` (the wrong "
                    "character set, like \"BeyoncÃ©\"), `artistInTitle` (\"Artist - Title\" as the title), "
                    "`numberInTitle` (\"03 Title\"), `junk` (\"(Official Video)\", a site's name, a file "
                    "extension), `spelling` (the artist or album is spelt another way on most of its songs), "
                    "`noAlbum`.\n"
                    "- Looking a song up online is at most a few calls to Deezer and MusicBrainz, only when "
                    "suggestions are asked for. Covers aren't changed here.\n"
                    "- Errors: anyone but an admin code 50; an unknown `id` 70; a value that can't be (an empty "
                    "title, a year that isn't one, an unknown `kind`) 10; nothing to undo, or a file that's gone, "
                    "code 0 with why.\n"),
    "encore.account": ("People's own pictures and names (Conductor 1.15), and their API keys (version 2). Each account may choose a picture and a "
                       "name to show; without them apps show the username and the picture Conductor draws from it. "
                       "Anyone signed in sees anyone's picture and hears when one changes; nobody who isn't signed "
                       "in does. The username itself never changes (logins, API keys and shares use it).",
                       [("getUser", "As before, with `displayName` (the name they chose, \"\" for none: show "
                         "`username`) and `avatar` (\"\" for the drawn picture, else a token that changes with each "
                         "picture). `getUsers` has the same two fields on each user."),
                        ("getAvatar", "`username` (default: you), `size` (32 to 512; by default 512 for a chosen "
                         "picture, 128 for the drawn one). A chosen picture is a JPEG, the drawn one a PNG. Add "
                         "`v=<avatar>` to the address so a new picture isn't hidden by the cache (`Cache-Control: "
                         "private, max-age=86400`). Sends an `ETag`; asked again with `If-None-Match` it answers 304."),
                        ("setAvatar", "`POST`, the picture as the body (JPEG, PNG or WebP, 8 MB at most, at least "
                         "64×64 and at most 8000×8000), the login in the address as query parameters (as "
                         "identifySong). Only for yourself. Conductor turns it the way the camera held it, cuts it to "
                         "the square in its middle, scales it to 512×512 and keeps it as a JPEG, so nothing else of "
                         "the file is kept (no EXIF: no location from a phone photo). The old picture is deleted. "
                         "Answers your `user` as getUser gives it."),
                        ("deleteAvatar", "`username` (an admin, for someone else; default: you): back to the drawn "
                         "picture. The `user` as getUser gives it."),
                        ("setProfile", "`displayName` (0 to 64 characters once trimmed, no control characters; \"\" "
                         "takes it away), `username` (an admin, for someone else; default: you). The `user` as getUser "
                         "gives it. Named for the whole profile: later fields join it."),
                        ("getApiKeys", "From version 2. The API keys your apps sign in with, oldest first: `id`, "
                         "`label`, `created`, `lastUsed` (absent: never). Never the key itself, which is shown only "
                         "when it's made. `username` (an admin, for someone else; default: you)."),
                        ("deleteApiKey", "From version 2. `id` (from getApiKeys): that key stops working at once. "
                         "`username` (an admin, for someone else; default: you). An unknown `id`: code 70.")],
                       "- An admin may take away someone's picture and change their name, but never choose a picture "
                       "for them.\n"
                       "- Every app signed in hears `profile` (`username`) on the event stream (encore.events) after "
                       "a picture or a name changes: read that user (getUser, getUsers) and their picture again.\n"
                       "- Pictures are kept in `<data>/avatars` and go into backups; a deleted user's picture is "
                       "deleted with them.\n"
                       "- Errors: a picture that isn't JPEG, PNG or WebP, one that's too small or has too many pixels, "
                       "or a name that's too long, code 10 with why; a body over 8 MB, HTTP 413 (\"The picture is too "
                       "large (8 MB at most)\"); choosing a picture for someone else (an admin too), or taking away "
                       "someone else's picture or changing their name without being an admin, code 50; an unknown "
                       "`username` 70.\n"),
    "encore.smartPlaylists": ("Smart playlists in Navidrome's rule format (all / any, is, contains, gt, lt, "
                              "inTheRange, inTheLast, before / after, inPlaylist…; sort, order, limit). Not Subsonic "
                              "calls: through the Navidrome stand-in Encore uses.", [],
                              "- `POST /auth/login` (JSON: username, password) → a token for the calls below "
                              "(`X-ND-Authorization: Bearer <token>`).\n"
                              "- `POST /api/playlist` (JSON: name, rules, public) makes one; `PUT /api/playlist/{id}` "
                              "changes it; `GET /api/playlist/{id}` gives its rules.\n"
                              "- They refill when read (at most once a minute) and can't be edited by hand "
                              "(`readonly` in getPlaylist). `inPlaylist` only sees your own playlists and public ones.\n"),
    "encore.playlistImages": ("A playlist's own picture. Through the Navidrome stand-in, like smart playlists.", [],
                              "- `POST /api/playlist/{id}/image` (the picture as the body) and `DELETE` the same.\n"
                              "- The picture is served by getCoverArt as `pl-<id>_…`.\n"),
}

DISPATCH_FILES = ["src/api/mod.rs", "src/api/catalog_api.rs"]


def read(p):
    return open(os.path.join(ROOT, p), encoding="utf-8").read()


def handlers():
    """call name -> (module path, function name)"""
    out = {}
    for f in DISPATCH_FILES:
        for m in re.finditer(r'^\s*"([a-zA-Z0-9]+)"(?:\s*\|\s*"[a-zA-Z0-9]+")*\s*=>\s*([a-zA-Z_:]+)\(', read(f), re.M):
            path = m.group(2)
            parts = path.split("::")
            fn = parts[-1]
            module = parts[-2] if len(parts) > 1 else os.path.splitext(os.path.basename(f))[0]
            out[m.group(1)] = (module, fn)
        for alt in re.finditer(r'^\s*"([a-zA-Z0-9]+)"((?:\s*\|\s*"[a-zA-Z0-9]+")+)\s*=>\s*([a-zA-Z_:]+)\(', read(f), re.M):
            for n in re.findall(r'"([a-zA-Z0-9]+)"', alt.group(2)):
                parts = alt.group(3).split("::")
                out[n] = (parts[-2] if len(parts) > 1 else "mod", parts[-1])
    return out


def body(module, fn):
    for dirpath, _, files in os.walk(os.path.join(ROOT, "src")):
        for f in files:
            if f == module + ".rs" or (module == "mod" and f == "mod.rs"):
                text = open(os.path.join(dirpath, f), encoding="utf-8").read()
                m = re.search(r'^(pub(\(crate\))? )?(async )?fn ' + re.escape(fn) + r'\b', text, re.M)
                if m:
                    rest = text[m.end():]
                    end = re.search(r'^(pub(\(crate\))? )?(async )?fn |^#\[|^mod |^impl ', rest, re.M)
                    return rest[: end.start() if end else len(rest)]
    return ""


def params(call, hs):
    if call not in hs:
        return []
    b = body(*hs[call])
    seen = {}
    for kind, name in re.findall(r'\.p\.(req|get|int|bool|all|float|i64)\("([a-zA-Z_]+)"\)', b):
        seen[name] = seen.get(name) == "required" or kind == "req"
    # JSON values (a device's state, a command, a synced value): json_param(c, "name")
    for name in re.findall(r'json_param\(c, "([a-zA-Z_]+)"\)', b):
        seen.setdefault(name, False)
    return [(n, "required" if r else "optional") for n, r in seen.items()]


def shape(call):
    p = os.path.join(SHAPES, call + ".json")
    return json.load(open(p)) if os.path.exists(p) else None


def page(ext, hs):
    what, calls, extra = EXTENSIONS[ext]
    out = [f"# `{ext}`", "", "<!-- Written by tools/api_docs.py from its EXTENSIONS, the handlers in src/ and "
           "docs/api/shapes/: edit those, then run it. -->", "", what, ""]
    if extra:
        out += [extra]
    for call, note in calls:
        out += [f"## `{call}`", "", note, ""]
        ps = params(call, hs)
        if ps:
            out += ["Parameters: " + ", ".join(f"`{n}`" + ("" if r == "optional" else " (required)") for n, r in ps) + ".", ""]
        sh = shape(call)
        if sh == {}:
            out += ["Answers \"ok\" with no fields.", ""]
        elif sh:
            out += ["| Field | Type |", "|---|---|"]
            for path, types in sh.items():
                out.append(f"| `{path}` | {' or '.join(types)} |")
            out.append("")
        elif call not in ("djAudio", "importUpload"):
            out += ["(No answer recorded yet.)", ""]
    out += ["From 1.0, a field here may gain company but never goes away or changes type (see "
            "[STABILITY.md](../STABILITY.md)).", ""]
    return "\n".join(out)


def main():
    hs = handlers()
    stale = []
    for ext in EXTENSIONS:
        path = os.path.join(ROOT, "docs", "api", ext + ".md")
        text = page(ext, hs)
        old = open(path, encoding="utf-8").read() if os.path.exists(path) else None
        if old != text:
            if "--check" in sys.argv:
                stale.append(os.path.relpath(path, ROOT))
            else:
                open(path, "w", encoding="utf-8").write(text)
    if stale:
        sys.exit("out of date (run python3 tools/api_docs.py): " + ", ".join(stale))


if __name__ == "__main__":
    main()
