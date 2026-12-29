# `encore.catalog`

<!-- Written by tools/api_docs.py from its EXTENSIONS, the handlers in src/ and docs/api/shapes/: edit those, then run it. -->

Stagehand: songs you don't have, from Deezer, marked ⬇ / ⏳ / ✕. They appear in search3, getAlbum and getArtist answers with `dz-…` ids (accepted everywhere an id is); hearting or adding one asks for it. Only with a downloader (or `catalog = true`). A library album's list from Deezer is looked up once and kept; a ⬇ song from it is filed into that album when it's downloaded (tagged with the album's name, artist, year, genre, disc and track).

- Playing one before it's here (`stream` with its `dz-t-…` id): your copy once it has arrived. Until then, with `instant_play`, the whole song at once from YouTube Music, sent as it's downloaded (its own format, Opus or AAC; `format` and `maxBitRate` don't apply; byte ranges do). Where that can't be (it's off, YouTube Music doesn't have the song, the VPN is down), Deezer's 30-second preview. With `slskd_incomplete` set, a song being downloaded from Soulseek is sent the same way from what has arrived of it (FLAC, MP3: the file as it is), as soon as its download begins; so is a song's file from a torrent, where Prowlarr and qBittorrent are set.
- `hold=true`: for an app that waits for the song itself, ten seconds of silence instead of the song or the preview. `hold=true&instant=true`: the song at once when it can be had, else the silence.
- `lookupSongs.instant`: songs play at once right now. A song's own `instant`, once someone asked to hear it: `finding` (looked for on YouTube Music), `playing` (its stream has the song), `failed` (it can't be played at once: wait for `status` to be `ready`). `failed` can become `playing` later (a Soulseek download that began): the stream has the song from then on, and an app that was sent silence asks for it again.

## `lookupSongs`

Where songs asked for are (status, and the song id once here); fetch=true asks for them, at most 100 new ones a call (the rest aren't in the answer: ask about them again; up to 1.15, no song after the 100th was, new or not). `ahead` (one or two ids: the songs that play next in the app's queue) gets them ready to play at once now, from YouTube Music, so they start with no wait when their turn comes; nothing is kept or asked for by it, and a song YouTube Music doesn't have gets no `instant` until someone listens to it (Conductor 1.15).

Parameters: `id`, `fetch`, `ahead`.

| Field | Type |
|---|---|
| `lookupSongs` | object |
| `lookupSongs.instant` | boolean |
| `lookupSongs.perDay` | number |
| `lookupSongs.playlist` | string |
| `lookupSongs.playlistId` | string |
| `lookupSongs.song` | array |
| `lookupSongs.song[]` | object |
| `lookupSongs.song[].id` | string |
| `lookupSongs.song[].instant` | string |
| `lookupSongs.song[].songId` | string |
| `lookupSongs.song[].status` | string |
| `lookupSongs.song[].temporary` | boolean |
| `lookupSongs.trialHours` | number |
| `lookupSongs.usedToday` | number |

## `getDiscoveries`

Songs you might like that you don't have.

| Field | Type |
|---|---|
| `discoveries` | object |
| `discoveries.section` | array |

## `getSongDiscoveries`

The same, around one song.

Parameters: `count`, `id` (required).

| Field | Type |
|---|---|
| `songDiscoveries` | object |
| `songDiscoveries.song` | array |

From 1.0, a field here may gain company but never goes away or changes type (see [STABILITY.md](../STABILITY.md)).
