# `encore.library`

<!-- Written by tools/api_docs.py from its EXTENSIONS, the handlers in src/ and docs/api/shapes/: edit those, then run it. -->

A library for each account, over one set of files. An account either shares the server's library (every account made before 1.11, and any made without `ownLibrary`) or has its own: only the songs it added. Nothing is copied: a song is one file, in as many libraries as have it. A library is what's listed, not what can be played: any id still plays, and playlists keep every song.

- In every answer with songs, albums or artists (search, lists, getAlbum, playlists, the queue…), one that's on the server and not in your library has `inLibrary: false`; the field is left out for what's yours. An album or artist is yours when a song of it is.
- Lists, genres, random songs, mixes, radio and smart playlists give your library. `search3` / `search2` with words give your library's matches first, then the rest of the server's (flagged), so anything can be found and added; an empty query lists your library only (what an app copies).
- `library=server` on a list or search call (`search3`, `getAlbumList2`, `getArtists`, `getRandomSongs`, `getSongsByGenre`, `getAlbum`, `getArtist`…) gives the whole server instead, flagged the same way: a "browse the server" view.
- `getAlbum` / `getArtist` give the songs / albums of it you have (counts and duration to match); when you have none of it, all of it, flagged.
- A song joins your own library when you heart it, rate it 4 or 5, heart its album, put it in a playlist of yours, or ask for it (a ⬇ song you hearted or added arrives in it). Taking the heart off doesn't take it out.
- A song fetched only for accounts with their own library is theirs alone (it isn't added to the shared library); an account sharing the library gets it with `addToLibrary`. Files copied into the music folders, Lidarr's albums and what accounts sharing the library ask for are the shared library.
- `getUser` / `getUsers` say `ownLibrary`; `createUser` and `updateUser` take `ownLibrary` (`updateUser` also `libraryStart` = `shared` | `mine`). An account made without it shares the library, as accounts always did.
- The `library` event (`encore.events`) tells your devices when your library changed.

## `getLibrary`

Yours: `own` (your own, or the shared one), how many songs, albums and artists it lists, and how many songs the server has.

| Field | Type |
|---|---|
| `library` | object |
| `library.albumCount` | number |
| `library.artistCount` | number |
| `library.own` | boolean |
| `library.serverSongCount` | number |
| `library.songCount` | number |

## `addToLibrary`

`id` (repeat it): songs, or an album's or artist's id for all their songs, into your library. `added`: how many were new to it.

Parameters: `id`.

| Field | Type |
|---|---|
| `library` | object |
| `library.added` | number |
| `library.albumCount` | number |
| `library.artistCount` | number |
| `library.own` | boolean |
| `library.serverSongCount` | number |
| `library.songCount` | number |

## `removeFromLibrary`

`id` (repeat it; songs, albums, artists): out of your library, their hearts with them. The files stay (only an admin deletes a song, with `removeSongs`), and your playlists keep them. `removed`; `shared`: songs of the shared library, which an account sharing it can't take out.

Parameters: `id`.

| Field | Type |
|---|---|
| `library` | object |
| `library.albumCount` | number |
| `library.artistCount` | number |
| `library.own` | boolean |
| `library.removed` | number |
| `library.serverSongCount` | number |
| `library.shared` | number |
| `library.songCount` | number |

## `setLibrary`

`own` = true | false: have your own library, or share the server's. Going to your own, `start` = `shared` (the default: it begins as the shared library is now, so nothing disappears) or `mine` (only what you hearted, rated 4 or 5, or have in a playlist of yours). `username`: someone else's (admins).

Parameters: `own`, `start`, `username`.

| Field | Type |
|---|---|
| `library` | object |
| `library.albumCount` | number |
| `library.artistCount` | number |
| `library.own` | boolean |
| `library.serverSongCount` | number |
| `library.songCount` | number |

From 1.0, a field here may gain company but never goes away or changes type (see [STABILITY.md](../STABILITY.md)).
