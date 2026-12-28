# `encore.account`

<!-- Written by tools/api_docs.py from its EXTENSIONS, the handlers in src/ and docs/api/shapes/: edit those, then run it. -->

People's own pictures and names (Conductor 1.15), and their API keys (version 2). Each account may choose a picture and a name to show; without them apps show the username and the picture Conductor draws from it. Anyone signed in sees anyone's picture and hears when one changes; nobody who isn't signed in does. The username itself never changes (logins, API keys and shares use it).

- An admin may take away someone's picture and change their name, but never choose a picture for them.
- Every app signed in hears `profile` (`username`) on the event stream (encore.events) after a picture or a name changes: read that user (getUser, getUsers) and their picture again.
- Pictures are kept in `<data>/avatars` and go into backups; a deleted user's picture is deleted with them.
- Errors: a picture that isn't JPEG, PNG or WebP, one that's too small or has too many pixels, or a name that's too long, code 10 with why; a body over 8 MB, HTTP 413 ("The picture is too large (8 MB at most)"); choosing a picture for someone else (an admin too), or taking away someone else's picture or changing their name without being an admin, code 50; an unknown `username` 70.

## `getUser`

As before, with `displayName` (the name they chose, "" for none: show `username`) and `avatar` ("" for the drawn picture, else a token that changes with each picture). `getUsers` has the same two fields on each user.

Parameters: `username`.

| Field | Type |
|---|---|
| `user` | object |
| `user.adminRole` | boolean |
| `user.avatar` | string |
| `user.commentRole` | boolean |
| `user.coverArtRole` | boolean |
| `user.displayName` | string |
| `user.downloadRole` | boolean |
| `user.email` | string |
| `user.folder` | array |
| `user.folder[]` | number |
| `user.jukeboxRole` | boolean |
| `user.ownLibrary` | boolean |
| `user.playlistRole` | boolean |
| `user.podcastRole` | boolean |
| `user.scrobblingEnabled` | boolean |
| `user.settingsRole` | boolean |
| `user.shareRole` | boolean |
| `user.streamRole` | boolean |
| `user.uploadRole` | boolean |
| `user.username` | string |
| `user.videoConversionRole` | boolean |

## `getAvatar`

`username` (default: you), `size` (32 to 512; by default 512 for a chosen picture, 128 for the drawn one). A chosen picture is a JPEG, the drawn one a PNG. Add `v=<avatar>` to the address so a new picture isn't hidden by the cache (`Cache-Control: private, max-age=86400`). Sends an `ETag`; asked again with `If-None-Match` it answers 304.

Parameters: `username`, `size`.

(No answer recorded yet.)

## `setAvatar`

`POST`, the picture as the body (JPEG, PNG or WebP, 8 MB at most, at least 64×64 and at most 8000×8000), the login in the address as query parameters (as identifySong). Only for yourself. Conductor turns it the way the camera held it, cuts it to the square in its middle, scales it to 512×512 and keeps it as a JPEG, so nothing else of the file is kept (no EXIF: no location from a phone photo). The old picture is deleted. Answers your `user` as getUser gives it.

| Field | Type |
|---|---|
| `user` | object |
| `user.adminRole` | boolean |
| `user.avatar` | string |
| `user.commentRole` | boolean |
| `user.coverArtRole` | boolean |
| `user.displayName` | string |
| `user.downloadRole` | boolean |
| `user.email` | string |
| `user.folder` | array |
| `user.folder[]` | number |
| `user.jukeboxRole` | boolean |
| `user.ownLibrary` | boolean |
| `user.playlistRole` | boolean |
| `user.podcastRole` | boolean |
| `user.scrobblingEnabled` | boolean |
| `user.settingsRole` | boolean |
| `user.shareRole` | boolean |
| `user.streamRole` | boolean |
| `user.uploadRole` | boolean |
| `user.username` | string |
| `user.videoConversionRole` | boolean |

## `deleteAvatar`

`username` (an admin, for someone else; default: you): back to the drawn picture. The `user` as getUser gives it.

| Field | Type |
|---|---|
| `user` | object |
| `user.adminRole` | boolean |
| `user.avatar` | string |
| `user.commentRole` | boolean |
| `user.coverArtRole` | boolean |
| `user.displayName` | string |
| `user.downloadRole` | boolean |
| `user.email` | string |
| `user.folder` | array |
| `user.folder[]` | number |
| `user.jukeboxRole` | boolean |
| `user.ownLibrary` | boolean |
| `user.playlistRole` | boolean |
| `user.podcastRole` | boolean |
| `user.scrobblingEnabled` | boolean |
| `user.settingsRole` | boolean |
| `user.shareRole` | boolean |
| `user.streamRole` | boolean |
| `user.uploadRole` | boolean |
| `user.username` | string |
| `user.videoConversionRole` | boolean |

## `setProfile`

`displayName` (0 to 64 characters once trimmed, no control characters; "" takes it away), `username` (an admin, for someone else; default: you). The `user` as getUser gives it. Named for the whole profile: later fields join it.

Parameters: `displayName`.

| Field | Type |
|---|---|
| `user` | object |
| `user.adminRole` | boolean |
| `user.avatar` | string |
| `user.commentRole` | boolean |
| `user.coverArtRole` | boolean |
| `user.displayName` | string |
| `user.downloadRole` | boolean |
| `user.email` | string |
| `user.folder` | array |
| `user.folder[]` | number |
| `user.jukeboxRole` | boolean |
| `user.ownLibrary` | boolean |
| `user.playlistRole` | boolean |
| `user.podcastRole` | boolean |
| `user.scrobblingEnabled` | boolean |
| `user.settingsRole` | boolean |
| `user.shareRole` | boolean |
| `user.streamRole` | boolean |
| `user.uploadRole` | boolean |
| `user.username` | string |
| `user.videoConversionRole` | boolean |

## `getApiKeys`

From version 2. The API keys your apps sign in with, oldest first: `id`, `label`, `created`, `lastUsed` (absent: never). Never the key itself, which is shown only when it's made. `username` (an admin, for someone else; default: you).

| Field | Type |
|---|---|
| `apiKeys` | object |
| `apiKeys.apiKey` | array |
| `apiKeys.apiKey[]` | object |
| `apiKeys.apiKey[].created` | string |
| `apiKeys.apiKey[].id` | string |
| `apiKeys.apiKey[].label` | string |
| `apiKeys.apiKey[].lastUsed` | string |

## `deleteApiKey`

From version 2. `id` (from getApiKeys): that key stops working at once. `username` (an admin, for someone else; default: you). An unknown `id`: code 70.

Parameters: `id` (required).

Answers "ok" with no fields.

From 1.0, a field here may gain company but never goes away or changes type (see [STABILITY.md](../STABILITY.md)).
