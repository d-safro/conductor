# `encore.search`

<!-- Written by tools/api_docs.py from its EXTENSIONS, the handlers in src/ and docs/api/shapes/: edit those, then run it. -->

Search that forgives, and songs found by their lyrics. `search3` and `search2` (every app's search) match the library's names folded: lower case, no accents, no punctuation ("beyonce" finds Beyoncé, "acdc" AC/DC, "dont" Don't). A word that's nowhere in the library is taken as misspelt and the nearest words stand in for it (one slip for 4 or 5 letters, two from 6); when nothing has every word, one of three or more may be missing. The best match comes first: a whole word before the start of one before the middle of one, the title before the artist before the album, an exact title first, then what you play most.

- Filters in a `search3` / `search2` query: `artist:` `album:` `title:` `genre:` (a word, or more in quotes: `artist:"pink floyd"`), `year:` (`year:1999`, `year:1990-1999`, `year:90s`), and `lyrics:` (everything after it, or what's in quotes) for songs by their words. A "phrase in quotes" must be there as written. Filters work alone too (`genre:jazz year:1959`); albums and artists are left out when a filter says nothing about them.
- When no song's names match as typed, `search3` / `search2` also give the songs whose lyrics have the words (after the songs whose names are near), so any app finds a song by a line of it. `lyrics=false` leaves them out, for an app that shows `searchLyrics` itself.
- An empty query (or `""`) still lists the whole library in name order, a page at a time.
- The lyrics searched are the ones in your files (tags, a `.lrc` beside the song) and the ones looked up online; with `lyrics_fetch_all` (and `lyrics_online`) the songs that have none are looked up in the background, the most played first, so every song can be found by its words.

## `searchLyrics`

`query`: the songs whose lyrics have these words, each with the `line` (or two lines in a row) where. The words in a row first, then all of them anywhere; misspelt words are corrected against the words of the lyrics, the last word counts as far as it's typed, and when no song has all of four or more words, all but one. `count` (default 20, at most 100), `offset`, `musicFolderId`.

Parameters: `query`, `count`, `offset`.

| Field | Type |
|---|---|
| `lyricsSearch` | object |
| `lyricsSearch.match` | array |
| `lyricsSearch.match[]` | object |
| `lyricsSearch.match[].line` | string |
| `lyricsSearch.match[].song` | object |
| `lyricsSearch.match[].song.album` | string |
| `lyricsSearch.match[].song.albumArtists` | array |
| `lyricsSearch.match[].song.albumArtists[]` | object |
| `lyricsSearch.match[].song.albumArtists[].id` | string |
| `lyricsSearch.match[].song.albumArtists[].name` | string |
| `lyricsSearch.match[].song.albumId` | string |
| `lyricsSearch.match[].song.artist` | string |
| `lyricsSearch.match[].song.artistId` | string |
| `lyricsSearch.match[].song.artists` | array |
| `lyricsSearch.match[].song.artists[]` | object |
| `lyricsSearch.match[].song.artists[].id` | string |
| `lyricsSearch.match[].song.artists[].name` | string |
| `lyricsSearch.match[].song.bitDepth` | number |
| `lyricsSearch.match[].song.bitRate` | number |
| `lyricsSearch.match[].song.bpm` | number |
| `lyricsSearch.match[].song.channelCount` | number |
| `lyricsSearch.match[].song.comment` | string |
| `lyricsSearch.match[].song.contentType` | string |
| `lyricsSearch.match[].song.contributors` | array |
| `lyricsSearch.match[].song.coverArt` | string |
| `lyricsSearch.match[].song.created` | string |
| `lyricsSearch.match[].song.displayAlbumArtist` | string |
| `lyricsSearch.match[].song.displayArtist` | string |
| `lyricsSearch.match[].song.displayComposer` | string |
| `lyricsSearch.match[].song.duration` | number |
| `lyricsSearch.match[].song.explicitStatus` | string |
| `lyricsSearch.match[].song.genre` | string |
| `lyricsSearch.match[].song.genres` | array |
| `lyricsSearch.match[].song.genres[]` | object |
| `lyricsSearch.match[].song.genres[].name` | string |
| `lyricsSearch.match[].song.id` | string |
| `lyricsSearch.match[].song.isDir` | boolean |
| `lyricsSearch.match[].song.isVideo` | boolean |
| `lyricsSearch.match[].song.isrc` | array |
| `lyricsSearch.match[].song.isrc[]` | string |
| `lyricsSearch.match[].song.mediaType` | string |
| `lyricsSearch.match[].song.moods` | array |
| `lyricsSearch.match[].song.musicBrainzId` | string |
| `lyricsSearch.match[].song.parent` | string |
| `lyricsSearch.match[].song.path` | string |
| `lyricsSearch.match[].song.playCount` | number |
| `lyricsSearch.match[].song.replayGain` | object |
| `lyricsSearch.match[].song.replayGain.trackGain` | number |
| `lyricsSearch.match[].song.samplingRate` | number |
| `lyricsSearch.match[].song.size` | number |
| `lyricsSearch.match[].song.sortName` | string |
| `lyricsSearch.match[].song.suffix` | string |
| `lyricsSearch.match[].song.title` | string |
| `lyricsSearch.match[].song.track` | number |
| `lyricsSearch.match[].song.type` | string |
| `lyricsSearch.match[].song.userRating` | number |
| `lyricsSearch.match[].song.year` | number |

From 1.0, a field here may gain company but never goes away or changes type (see [STABILITY.md](../STABILITY.md)).
