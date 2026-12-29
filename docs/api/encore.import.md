# `encore.import`

<!-- Written by tools/api_docs.py from its EXTENSIONS, the handlers in src/ and docs/api/shapes/: edit those, then run it. -->

Transpose: bring in liked songs, playlists, plays and more from other services' exports or accounts. You see what would change first; each import can be undone.

## `importUpload`

POST, the export as the body, name = its file name (no answer shape recorded: see getImport).

## `importOnline`

source = spotify | lastfm | deezer, account: read from the service.

Parameters: `source` (required), `account`.

| Field | Type |
|---|---|
| `import` | object |
| `import.auto` | boolean |
| `import.created` | number |
| `import.done` | null or number |
| `import.error` | null or string |
| `import.from` | string |
| `import.id` | string |
| `import.link` | null |
| `import.options` | object |
| `import.progress` | number |
| `import.report` | object |
| `import.source` | string |
| `import.status` | string |
| `import.userId` | string |

## `importLink`

url: a playlist's or album's link as Share gives it (Spotify, Apple Music, Deezer, TIDAL; a Deezer profile's), read from that service. It waits at its preview like the others; start = true brings it in at once (askMissing, keepSynced as for startImport). A playlist remembers its link: the same link updates the playlist it made. Version 2.

Parameters: `url` (required), `start`, `keepSynced`.

| Field | Type |
|---|---|
| `import` | object |
| `import.auto` | boolean |
| `import.created` | number |
| `import.done` | null |
| `import.error` | null |
| `import.from` | string |
| `import.id` | string |
| `import.link` | string |
| `import.options` | object |
| `import.options.albums` | boolean |
| `import.options.artists` | boolean |
| `import.options.askMissing` | number |
| `import.options.auto` | boolean |
| `import.options.counts` | boolean |
| `import.options.keepSynced` | null |
| `import.options.liked` | boolean |
| `import.options.playlists` | boolean |
| `import.options.plays` | boolean |
| `import.options.podcasts` | boolean |
| `import.options.ratings` | boolean |
| `import.progress` | number |
| `import.report` | object |
| `import.source` | string |
| `import.status` | string |
| `import.userId` | string |

## `getImports`

Your imports.

| Field | Type |
|---|---|
| `imports` | object |
| `imports.import` | array |
| `imports.import[]` | object |
| `imports.import[].auto` | boolean |
| `imports.import[].created` | number |
| `imports.import[].done` | null or number |
| `imports.import[].error` | null or string |
| `imports.import[].from` | string |
| `imports.import[].id` | string |
| `imports.import[].link` | null |
| `imports.import[].options` | object |
| `imports.import[].options.albums` | boolean |
| `imports.import[].options.artists` | boolean |
| `imports.import[].options.askMissing` | number |
| `imports.import[].options.auto` | boolean |
| `imports.import[].options.counts` | boolean |
| `imports.import[].options.keepSynced` | null |
| `imports.import[].options.liked` | boolean |
| `imports.import[].options.playlists` | boolean |
| `imports.import[].options.plays` | boolean |
| `imports.import[].options.podcasts` | boolean |
| `imports.import[].options.ratings` | boolean |
| `imports.import[].progress` | number |
| `imports.import[].report` | object |
| `imports.import[].report.by` | object |
| `imports.import[].report.by.name` | number |
| `imports.import[].report.changes` | object |
| `imports.import[].report.changes.albums` | number |
| `imports.import[].report.changes.counts` | number |
| `imports.import[].report.changes.follows` | number |
| `imports.import[].report.changes.hearts` | number |
| `imports.import[].report.changes.lists` | array |
| `imports.import[].report.changes.lists[]` | object |
| `imports.import[].report.changes.lists[].id` | string |
| `imports.import[].report.changes.lists[].missing` | number |
| `imports.import[].report.changes.lists[].name` | string |
| `imports.import[].report.changes.lists[].new` | boolean |
| `imports.import[].report.changes.lists[].songs` | number |
| `imports.import[].report.changes.playlistsNew` | number |
| `imports.import[].report.changes.playlistsUpdated` | number |
| `imports.import[].report.changes.plays` | number |
| `imports.import[].report.changes.playsAlreadyThere` | number |
| `imports.import[].report.changes.podcasts` | number |
| `imports.import[].report.changes.ratings` | number |
| `imports.import[].report.changes.requests` | number |
| `imports.import[].report.changes.skips` | number |
| `imports.import[].report.found` | object |
| `imports.import[].report.found.albumSongs` | number |
| `imports.import[].report.found.albums` | number |
| `imports.import[].report.found.artists` | number |
| `imports.import[].report.found.counts` | number |
| `imports.import[].report.found.liked` | number |
| `imports.import[].report.found.playlistSongs` | number |
| `imports.import[].report.found.playlists` | number |
| `imports.import[].report.found.plays` | number |
| `imports.import[].report.found.podcasts` | number |
| `imports.import[].report.found.ratings` | number |
| `imports.import[].report.found.skips` | number |
| `imports.import[].report.matchRate` | number |
| `imports.import[].report.matched` | object |
| `imports.import[].report.matched.albumSongs` | number |
| `imports.import[].report.matched.albums` | number |
| `imports.import[].report.matched.artists` | number |
| `imports.import[].report.matched.counts` | number |
| `imports.import[].report.matched.liked` | number |
| `imports.import[].report.matched.playlistSongs` | number |
| `imports.import[].report.matched.playlists` | number |
| `imports.import[].report.matched.plays` | number |
| `imports.import[].report.matched.podcasts` | number |
| `imports.import[].report.matched.ratings` | number |
| `imports.import[].report.matched.skips` | number |
| `imports.import[].report.missingTotal` | number |
| `imports.import[].report.notes` | array |
| `imports.import[].report.songs` | number |
| `imports.import[].report.songsMatched` | number |
| `imports.import[].report.sources` | array |
| `imports.import[].report.sources[]` | string |
| `imports.import[].source` | string |
| `imports.import[].status` | string |
| `imports.import[].userId` | string |

## `getImport`

id: one, with its report.

| Field | Type |
|---|---|
| `import` | object |
| `import.auto` | boolean |
| `import.created` | number |
| `import.done` | null or number |
| `import.error` | null or string |
| `import.from` | string |
| `import.id` | string |
| `import.link` | null or string |
| `import.options` | object |
| `import.options.albums` | boolean |
| `import.options.artists` | boolean |
| `import.options.askMissing` | number |
| `import.options.auto` | boolean |
| `import.options.counts` | boolean |
| `import.options.keepSynced` | boolean or null |
| `import.options.liked` | boolean |
| `import.options.playlists` | boolean |
| `import.options.plays` | boolean |
| `import.options.podcasts` | boolean |
| `import.options.ratings` | boolean |
| `import.progress` | number |
| `import.report` | object |
| `import.report.albumsMissing` | array |
| `import.report.artistsMissing` | array |
| `import.report.artistsMissing[]` | string |
| `import.report.by` | object |
| `import.report.by.asked` | number |
| `import.report.by.name` | number |
| `import.report.changes` | object |
| `import.report.changes.albums` | number |
| `import.report.changes.counts` | number |
| `import.report.changes.follows` | number |
| `import.report.changes.hearts` | number |
| `import.report.changes.lists` | array |
| `import.report.changes.lists[]` | object |
| `import.report.changes.lists[].id` | string |
| `import.report.changes.lists[].missing` | number |
| `import.report.changes.lists[].name` | string |
| `import.report.changes.lists[].new` | boolean |
| `import.report.changes.lists[].songs` | number |
| `import.report.changes.playlistsNew` | number |
| `import.report.changes.playlistsUpdated` | number |
| `import.report.changes.plays` | number |
| `import.report.changes.playsAlreadyThere` | number |
| `import.report.changes.podcasts` | number |
| `import.report.changes.ratings` | number |
| `import.report.changes.requests` | number |
| `import.report.changes.skips` | number |
| `import.report.found` | object |
| `import.report.found.albumSongs` | number |
| `import.report.found.albums` | number |
| `import.report.found.artists` | number |
| `import.report.found.counts` | number |
| `import.report.found.liked` | number |
| `import.report.found.playlistSongs` | number |
| `import.report.found.playlists` | number |
| `import.report.found.plays` | number |
| `import.report.found.podcasts` | number |
| `import.report.found.ratings` | number |
| `import.report.found.skips` | number |
| `import.report.matchRate` | number |
| `import.report.matched` | object |
| `import.report.matched.albumSongs` | number |
| `import.report.matched.albums` | number |
| `import.report.matched.artists` | number |
| `import.report.matched.counts` | number |
| `import.report.matched.liked` | number |
| `import.report.matched.playlistSongs` | number |
| `import.report.matched.playlists` | number |
| `import.report.matched.plays` | number |
| `import.report.matched.podcasts` | number |
| `import.report.matched.ratings` | number |
| `import.report.matched.skips` | number |
| `import.report.missing` | array |
| `import.report.missingTotal` | number |
| `import.report.missing[]` | object |
| `import.report.missing[].album` | string |
| `import.report.missing[].artist` | string |
| `import.report.missing[].deezer` | number |
| `import.report.missing[].duration_ms` | number |
| `import.report.missing[].liked` | boolean |
| `import.report.missing[].playlists` | array |
| `import.report.missing[].playlists[]` | string |
| `import.report.missing[].plays` | number |
| `import.report.missing[].spotify` | string |
| `import.report.missing[].title` | string |
| `import.report.notes` | array |
| `import.report.notes[]` | string |
| `import.report.songs` | number |
| `import.report.songsMatched` | number |
| `import.report.sources` | array |
| `import.report.sources[]` | string |
| `import.source` | string |
| `import.status` | string |
| `import.userId` | string |

## `startImport`

id, kinds, askMissing (a number, or all), keepSynced (a linked playlist is read again every `link_sync_hours`): bring it in.

Parameters: `kinds`, `keepSynced`.

| Field | Type |
|---|---|
| `import` | object |
| `import.auto` | boolean |
| `import.created` | number |
| `import.done` | null or number |
| `import.error` | null or string |
| `import.from` | string |
| `import.id` | string |
| `import.link` | null or string |
| `import.options` | object |
| `import.options.albums` | boolean |
| `import.options.artists` | boolean |
| `import.options.askMissing` | number |
| `import.options.auto` | boolean |
| `import.options.counts` | boolean |
| `import.options.keepSynced` | boolean or null |
| `import.options.liked` | boolean |
| `import.options.playlists` | boolean |
| `import.options.plays` | boolean |
| `import.options.podcasts` | boolean |
| `import.options.ratings` | boolean |
| `import.progress` | number |
| `import.report` | object |
| `import.report.albumsMissing` | array |
| `import.report.artistsMissing` | array |
| `import.report.artistsMissing[]` | string |
| `import.report.by` | object |
| `import.report.by.name` | number |
| `import.report.changes` | object |
| `import.report.changes.albums` | number |
| `import.report.changes.counts` | number |
| `import.report.changes.follows` | number |
| `import.report.changes.hearts` | number |
| `import.report.changes.lists` | array |
| `import.report.changes.lists[]` | object |
| `import.report.changes.lists[].id` | string |
| `import.report.changes.lists[].missing` | number |
| `import.report.changes.lists[].name` | string |
| `import.report.changes.lists[].new` | boolean |
| `import.report.changes.lists[].songs` | number |
| `import.report.changes.playlistsNew` | number |
| `import.report.changes.playlistsUpdated` | number |
| `import.report.changes.plays` | number |
| `import.report.changes.playsAlreadyThere` | number |
| `import.report.changes.podcasts` | number |
| `import.report.changes.ratings` | number |
| `import.report.changes.requests` | number |
| `import.report.changes.skips` | number |
| `import.report.found` | object |
| `import.report.found.albumSongs` | number |
| `import.report.found.albums` | number |
| `import.report.found.artists` | number |
| `import.report.found.counts` | number |
| `import.report.found.liked` | number |
| `import.report.found.playlistSongs` | number |
| `import.report.found.playlists` | number |
| `import.report.found.plays` | number |
| `import.report.found.podcasts` | number |
| `import.report.found.ratings` | number |
| `import.report.found.skips` | number |
| `import.report.matchRate` | number |
| `import.report.matched` | object |
| `import.report.matched.albumSongs` | number |
| `import.report.matched.albums` | number |
| `import.report.matched.artists` | number |
| `import.report.matched.counts` | number |
| `import.report.matched.liked` | number |
| `import.report.matched.playlistSongs` | number |
| `import.report.matched.playlists` | number |
| `import.report.matched.plays` | number |
| `import.report.matched.podcasts` | number |
| `import.report.matched.ratings` | number |
| `import.report.matched.skips` | number |
| `import.report.missing` | array |
| `import.report.missingTotal` | number |
| `import.report.missing[]` | object |
| `import.report.missing[].album` | string |
| `import.report.missing[].artist` | string |
| `import.report.missing[].deezer` | number |
| `import.report.missing[].duration_ms` | number |
| `import.report.missing[].liked` | boolean |
| `import.report.missing[].playlists` | array |
| `import.report.missing[].playlists[]` | string |
| `import.report.missing[].plays` | number |
| `import.report.missing[].spotify` | string |
| `import.report.missing[].title` | string |
| `import.report.notes` | array |
| `import.report.songs` | number |
| `import.report.songsMatched` | number |
| `import.report.sources` | array |
| `import.report.sources[]` | string |
| `import.source` | string |
| `import.status` | string |
| `import.userId` | string |

## `undoImport`

id: take it back.

| Field | Type |
|---|---|
| `import` | object |
| `import.auto` | boolean |
| `import.created` | number |
| `import.done` | number |
| `import.error` | null or string |
| `import.from` | string |
| `import.id` | string |
| `import.link` | null or string |
| `import.options` | object |
| `import.options.albums` | boolean |
| `import.options.artists` | boolean |
| `import.options.askMissing` | number |
| `import.options.auto` | boolean |
| `import.options.counts` | boolean |
| `import.options.keepSynced` | null |
| `import.options.liked` | boolean |
| `import.options.playlists` | boolean |
| `import.options.plays` | boolean |
| `import.options.podcasts` | boolean |
| `import.options.ratings` | boolean |
| `import.progress` | number |
| `import.report` | object |
| `import.report.albumsMissing` | array |
| `import.report.artistsMissing` | array |
| `import.report.artistsMissing[]` | string |
| `import.report.by` | object |
| `import.report.by.asked` | number |
| `import.report.by.name` | number |
| `import.report.changes` | object |
| `import.report.changes.albums` | number |
| `import.report.changes.counts` | number |
| `import.report.changes.follows` | number |
| `import.report.changes.hearts` | number |
| `import.report.changes.lists` | array |
| `import.report.changes.lists[]` | object |
| `import.report.changes.lists[].id` | string |
| `import.report.changes.lists[].missing` | number |
| `import.report.changes.lists[].name` | string |
| `import.report.changes.lists[].new` | boolean |
| `import.report.changes.lists[].songs` | number |
| `import.report.changes.playlistsNew` | number |
| `import.report.changes.playlistsUpdated` | number |
| `import.report.changes.plays` | number |
| `import.report.changes.playsAlreadyThere` | number |
| `import.report.changes.podcasts` | number |
| `import.report.changes.ratings` | number |
| `import.report.changes.requests` | number |
| `import.report.changes.skips` | number |
| `import.report.found` | object |
| `import.report.found.albumSongs` | number |
| `import.report.found.albums` | number |
| `import.report.found.artists` | number |
| `import.report.found.counts` | number |
| `import.report.found.liked` | number |
| `import.report.found.playlistSongs` | number |
| `import.report.found.playlists` | number |
| `import.report.found.plays` | number |
| `import.report.found.podcasts` | number |
| `import.report.found.ratings` | number |
| `import.report.found.skips` | number |
| `import.report.matchRate` | number |
| `import.report.matched` | object |
| `import.report.matched.albumSongs` | number |
| `import.report.matched.albums` | number |
| `import.report.matched.artists` | number |
| `import.report.matched.counts` | number |
| `import.report.matched.liked` | number |
| `import.report.matched.playlistSongs` | number |
| `import.report.matched.playlists` | number |
| `import.report.matched.plays` | number |
| `import.report.matched.podcasts` | number |
| `import.report.matched.ratings` | number |
| `import.report.matched.skips` | number |
| `import.report.missing` | array |
| `import.report.missingTotal` | number |
| `import.report.missing[]` | object |
| `import.report.missing[].album` | string |
| `import.report.missing[].artist` | string |
| `import.report.missing[].liked` | boolean |
| `import.report.missing[].playlists` | array |
| `import.report.missing[].playlists[]` | string |
| `import.report.missing[].plays` | number |
| `import.report.missing[].spotify` | string |
| `import.report.missing[].title` | string |
| `import.report.notes` | array |
| `import.report.songs` | number |
| `import.report.songsMatched` | number |
| `import.report.sources` | array |
| `import.report.sources[]` | string |
| `import.source` | string |
| `import.status` | string |
| `import.userId` | string |

## `deleteImport`

id: forget it.

Answers "ok" with no fields.

## `getLinkedPlaylists`

Your playlists that came from a link (id: only that playlist), each with where from, how many songs it has there and here, and how many are on their way; the services whose links this server reads (ready, or a note saying what's missing); canAsk: songs you don't have can be asked for. `synced`: when it was last read, in milliseconds. Version 2.

Parameters: `id`.

| Field | Type |
|---|---|
| `linkedPlaylists` | object |
| `linkedPlaylists.canAsk` | boolean |
| `linkedPlaylists.playlist` | array |
| `linkedPlaylists.playlist[]` | object |
| `linkedPlaylists.playlist[].askMissing` | boolean |
| `linkedPlaylists.playlist[].error` | null |
| `linkedPlaylists.playlist[].have` | number |
| `linkedPlaylists.playlist[].keepSynced` | boolean |
| `linkedPlaylists.playlist[].name` | string |
| `linkedPlaylists.playlist[].notFound` | number |
| `linkedPlaylists.playlist[].playlistId` | string |
| `linkedPlaylists.playlist[].service` | string |
| `linkedPlaylists.playlist[].serviceName` | string |
| `linkedPlaylists.playlist[].songs` | number |
| `linkedPlaylists.playlist[].synced` | number |
| `linkedPlaylists.playlist[].syncing` | boolean |
| `linkedPlaylists.playlist[].title` | string |
| `linkedPlaylists.playlist[].url` | string |
| `linkedPlaylists.playlist[].waiting` | number |
| `linkedPlaylists.service` | array |
| `linkedPlaylists.service[]` | object |
| `linkedPlaylists.service[].id` | string |
| `linkedPlaylists.service[].name` | string |
| `linkedPlaylists.service[].note` | string |
| `linkedPlaylists.service[].ready` | boolean |
| `linkedPlaylists.syncHours` | number |

## `updateLinkedPlaylist`

id (the playlist), keepSynced: keep it up to date, or stop; sync = true: read it again now (the import doing it is in the answer). Version 2.

Parameters: `keepSynced`, `sync`.

| Field | Type |
|---|---|
| `import` | object |
| `import.auto` | boolean |
| `import.created` | number |
| `import.done` | null |
| `import.error` | null |
| `import.from` | string |
| `import.id` | string |
| `import.link` | string |
| `import.options` | object |
| `import.options.albums` | boolean |
| `import.options.artists` | boolean |
| `import.options.askMissing` | number |
| `import.options.auto` | boolean |
| `import.options.counts` | boolean |
| `import.options.keepSynced` | null |
| `import.options.liked` | boolean |
| `import.options.playlists` | boolean |
| `import.options.plays` | boolean |
| `import.options.podcasts` | boolean |
| `import.options.ratings` | boolean |
| `import.progress` | number |
| `import.report` | object |
| `import.source` | string |
| `import.status` | string |
| `import.userId` | string |
| `linkedPlaylist` | object |
| `linkedPlaylist.askMissing` | boolean |
| `linkedPlaylist.error` | null |
| `linkedPlaylist.have` | number |
| `linkedPlaylist.keepSynced` | boolean |
| `linkedPlaylist.name` | string |
| `linkedPlaylist.notFound` | number |
| `linkedPlaylist.playlistId` | string |
| `linkedPlaylist.service` | string |
| `linkedPlaylist.serviceName` | string |
| `linkedPlaylist.songs` | number |
| `linkedPlaylist.synced` | number |
| `linkedPlaylist.syncing` | boolean |
| `linkedPlaylist.title` | string |
| `linkedPlaylist.url` | string |
| `linkedPlaylist.waiting` | number |

## `unlinkPlaylist`

id: forget where the playlist came from (it stays as it is). Version 2.

Answers "ok" with no fields.

From 1.0, a field here may gain company but never goes away or changes type (see [STABILITY.md](../STABILITY.md)).
