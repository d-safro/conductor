# `encore.tags`

<!-- Written by tools/api_docs.py from its EXTENSIONS, the handlers in src/ and docs/api/shapes/: edit those, then run it. -->

Fix a song's details by hand: title, artist, album, album artist, track, disc, year, genre. With suggested fixes (the song as it was asked for, Deezer, MusicBrainz, the file's name, the rest of the library), undo, and the list of songs whose details look wrong. Admins only: the files are everyone's.

- The change is written into the file's own tags, so every app and a rescan see it. When the file can't be written (a read-only server or library, a format that takes no tags) it's kept on the server and laid over what the file says at every scan (`keptOnServer`, `inFile` false).
- A song's id stays what it was (it's of the file, not of its details); its album and artist ids follow the new names, except with `wholeAlbum`, where the album keeps its id.
- Every app hears `songsChanged` (`ids`) on the event stream after a change or an undo.
- `problems`: `noTitle` (none, or only the file's name), `noArtist` (none, or "Unknown"), `garbled` (the wrong character set, like "BeyoncÃ©"), `artistInTitle` ("Artist - Title" as the title), `numberInTitle` ("03 Title"), `junk` ("(Official Video)", a site's name, a file extension), `spelling` (the artist or album is spelt another way on most of its songs), `noAlbum`.
- Looking a song up online is at most a few calls to Deezer and MusicBrainz, only when suggestions are asked for. Covers aren't changed here.
- Errors: anyone but an admin code 50; an unknown `id` 70; a value that can't be (an empty title, a year that isn't one, an unknown `kind`) 10; nothing to undo, or a file that's gone, code 0 with why.

## `getSongTags`

`id` (required): the song's `tags` as they are (a detail it doesn't have is left out), its `path` in `library`, the other songs on its album (`albumSongs`), what looks wrong (`problems`), and whether it was changed here: `edited`, `inFile` (the change is in the file itself), `canUndo`, with `before` (the details undo would bring back).

| Field | Type |
|---|---|
| `songTags` | object |
| `songTags.albumId` | string |
| `songTags.albumSongs` | number |
| `songTags.canEdit` | boolean |
| `songTags.canUndo` | boolean |
| `songTags.coverArt` | string |
| `songTags.duration` | number |
| `songTags.edited` | boolean |
| `songTags.id` | string |
| `songTags.ignored` | boolean |
| `songTags.inFile` | boolean |
| `songTags.library` | string |
| `songTags.path` | string |
| `songTags.problems` | array |
| `songTags.problems[]` | string |
| `songTags.suffix` | string |
| `songTags.tags` | object |
| `songTags.tags.album` | string |
| `songTags.tags.albumArtist` | string |
| `songTags.tags.artist` | string |
| `songTags.tags.title` | string |
| `songTags.tags.track` | number |
| `songTags.tags.year` | number |
| `songTags.writesFiles` | boolean |

## `getTagSuggestions`

`id` (required), `query`: suggested details for the song, the likeliest first. Each has its `source` (`request`: what was asked for when it was downloaded; `deezer`; `musicbrainz`; `tidy`: Conductor's own rules; `library`: how the rest of the library spells it; `file`: the file's name and folders), a `name` to show, `confidence` (0-100), the whole `tags` it would give and `changes` (the fields that would differ; never empty). `query`: look the song up by these words instead of its own details (they may be the wrong ones). `online` false: `tags_online` is off, so only what Conductor can tell by itself; `sources`: who was asked.

Parameters: `query`.

| Field | Type |
|---|---|
| `tagSuggestions` | object |
| `tagSuggestions.id` | string |
| `tagSuggestions.online` | boolean |
| `tagSuggestions.query` | string |
| `tagSuggestions.sources` | array |
| `tagSuggestions.sources[]` | string |
| `tagSuggestions.suggestion` | array |
| `tagSuggestions.suggestion[]` | object |
| `tagSuggestions.suggestion[].changes` | array |
| `tagSuggestions.suggestion[].changes[]` | string |
| `tagSuggestions.suggestion[].confidence` | number |
| `tagSuggestions.suggestion[].coverUrl` | string |
| `tagSuggestions.suggestion[].name` | string |
| `tagSuggestions.suggestion[].source` | string |
| `tagSuggestions.suggestion[].tags` | object |
| `tagSuggestions.suggestion[].tags.album` | string |
| `tagSuggestions.suggestion[].tags.albumArtist` | string |
| `tagSuggestions.suggestion[].tags.artist` | string |
| `tagSuggestions.suggestion[].tags.disc` | number |
| `tagSuggestions.suggestion[].tags.genre` | string |
| `tagSuggestions.suggestion[].tags.title` | string |
| `tagSuggestions.suggestion[].tags.track` | number |
| `tagSuggestions.suggestion[].tags.year` | number |

## `setSongTags`

`id` (required), then any of `title`, `artist`, `album`, `albumArtist`, `track`, `disc`, `year`, `genre`: only the fields sent change, and one sent empty is taken out (not the title or the artist). `wholeAlbum=true`: the album's name, album artist, year and genre go on every song of the album (the album keeps its id, so hearts and ratings stay). The song as getSongTags gives it, with `changed` (songs changed) and `keptOnServer` (of those, the ones whose file couldn't be written: `note` says why).

Parameters: `id` (required), `wholeAlbum`.

| Field | Type |
|---|---|
| `songTags` | object |
| `songTags.albumId` | string |
| `songTags.albumSongs` | number |
| `songTags.before` | object |
| `songTags.before.album` | string |
| `songTags.before.title` | string |
| `songTags.before.year` | number |
| `songTags.canEdit` | boolean |
| `songTags.canUndo` | boolean |
| `songTags.changed` | number |
| `songTags.coverArt` | string |
| `songTags.duration` | number |
| `songTags.edited` | boolean |
| `songTags.id` | string |
| `songTags.ignored` | boolean |
| `songTags.inFile` | boolean |
| `songTags.keptOnServer` | number |
| `songTags.library` | string |
| `songTags.note` | string |
| `songTags.path` | string |
| `songTags.problems` | array |
| `songTags.problems[]` | string |
| `songTags.suffix` | string |
| `songTags.tags` | object |
| `songTags.tags.album` | string |
| `songTags.tags.albumArtist` | string |
| `songTags.tags.artist` | string |
| `songTags.tags.genre` | string |
| `songTags.tags.title` | string |
| `songTags.tags.track` | number |
| `songTags.tags.year` | number |
| `songTags.writesFiles` | boolean |

## `undoSongTags`

`id` (required): take back what was changed here; the details are what the file said before the first change. The song as getSongTags gives it.

Parameters: `id` (required).

| Field | Type |
|---|---|
| `songTags` | object |
| `songTags.albumId` | string |
| `songTags.albumSongs` | number |
| `songTags.canEdit` | boolean |
| `songTags.canUndo` | boolean |
| `songTags.coverArt` | string |
| `songTags.duration` | number |
| `songTags.edited` | boolean |
| `songTags.id` | string |
| `songTags.ignored` | boolean |
| `songTags.inFile` | boolean |
| `songTags.library` | string |
| `songTags.path` | string |
| `songTags.problems` | array |
| `songTags.problems[]` | string |
| `songTags.suffix` | string |
| `songTags.tags` | object |
| `songTags.tags.title` | string |
| `songTags.writesFiles` | boolean |

## `getTagProblems`

The songs whose details look wrong, the gravest first, each with `problems` and the `fix` Conductor's rules would make (send it to setSongTags as it is; empty when the rules have none). `kind`: only these (`noTitle`, `noArtist`, `garbled`, `artistInTitle`, `numberInTitle`, `junk`, `spelling`, `noAlbum`). `offset`, `count` (default 50, at most 500, 0 for the counts alone). `ignored=true`: the ones set aside instead. `counts` is of every kind, whatever `kind` says.

Parameters: `kind`, `offset`, `count`, `ignored`.

| Field | Type |
|---|---|
| `tagProblems` | object |
| `tagProblems.counts` | object |
| `tagProblems.counts.artistInTitle` | number |
| `tagProblems.counts.garbled` | number |
| `tagProblems.counts.junk` | number |
| `tagProblems.counts.noAlbum` | number |
| `tagProblems.counts.noArtist` | number |
| `tagProblems.counts.noTitle` | number |
| `tagProblems.counts.numberInTitle` | number |
| `tagProblems.counts.spelling` | number |
| `tagProblems.ignored` | number |
| `tagProblems.offset` | number |
| `tagProblems.song` | array |
| `tagProblems.song[]` | object |
| `tagProblems.song[].coverArt` | string |
| `tagProblems.song[].duration` | number |
| `tagProblems.song[].fix` | object |
| `tagProblems.song[].fix.album` | string |
| `tagProblems.song[].fix.albumArtist` | string |
| `tagProblems.song[].fix.artist` | string |
| `tagProblems.song[].fix.title` | string |
| `tagProblems.song[].fix.track` | number |
| `tagProblems.song[].fix.year` | number |
| `tagProblems.song[].id` | string |
| `tagProblems.song[].path` | string |
| `tagProblems.song[].problems` | array |
| `tagProblems.song[].problems[]` | string |
| `tagProblems.song[].tags` | object |
| `tagProblems.song[].tags.album` | string |
| `tagProblems.song[].tags.albumArtist` | string |
| `tagProblems.song[].tags.artist` | string |
| `tagProblems.song[].tags.title` | string |
| `tagProblems.song[].tags.track` | number |
| `tagProblems.total` | number |

## `ignoreTagProblems`

`id` (repeat it), `ignore` (default true): these songs are fine the way they are, so getTagProblems leaves them out; false brings them back.

Parameters: `id`, `ignore`.

Answers "ok" with no fields.

From 1.0, a field here may gain company but never goes away or changes type (see [STABILITY.md](../STABILITY.md)).
