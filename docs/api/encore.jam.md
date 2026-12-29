# `encore.jam`

<!-- Written by tools/api_docs.py from its EXTENSIONS, the handlers in src/ and docs/api/shapes/: edit those, then run it. -->

Ensemble: listen together. The host starts a Jam; guests open a link on the separate Jam listener (`jam_listen`, `jam_public_url`), search, add and reorder songs. From version 2 they can also hear the music on their own devices, in time with the host.

Guests, on the Jam listener (no login, the link is the key; each limited per address, and per guest by the id their page gives itself, `g`): `GET /jam/<token>/state` (also `listen`, `now`, `rev` and `people`), `GET /jam/<token>/time`, `GET /jam/<token>/events` (server-sent events: `state`, the same answer again whenever it changes; `ended`), `GET /jam/<token>/stream/<id>` (the file of the playing song, one of the next 5 or the last 3, with Range; 403 while `listen` is off, 404 for any other song) and `POST /jam/<token>/here` (`g`, `n`, `id`, `positionMs`, `at`, `state` playing / buffering / paused / off, `diffMs`: where this guest is, every 5 s; not said for 15 s, they're only here).
## `jamStart`

Start one; its link and token. `listen` (true / false): guests may hear the music on their own devices. Asked again by the host, it's the same Jam, with `listen` changed. `id`: the device (as in deviceHello), said with every call about the Jam except jamTime. An account has one Jam: started on another of its devices, it goes on there with the same link, and the device it was on gets error 70. `token`: about the Jam this device has; it never takes one over (error 70 if it's over here). Without `id`, it's refused while a device that said its own has it on.

Parameters: `name`, `listen`, `token`.

| Field | Type |
|---|---|
| `jam` | object |
| `jam.listen` | boolean |
| `jam.now` | number |
| `jam.token` | string |
| `jam.url` | string |

## `jamTime`

The server's clock (`now`, ms), for the playhead. Asked a few times; the answer that came back fastest is the one to keep (half its round trip is the most it's wrong by).

| Field | Type |
|---|---|
| `jam` | object |
| `jam.now` | number |

## `jamState`

The host's queue and position, sent for the guests. For listening along it carries the playhead, `play`: `id` (the song), `positionMs`, `at` (the server's time that position was true, by jamTime's clock), `playing`, `durationMs` and `n` (goes up with every change: one said before what the server has, by both `n` and `at`, is left out); and `listen` again, so a restarted server knows.

Parameters: `token`, `state`.

| Field | Type |
|---|---|
| `jam` | object |
| `jam.now` | number |

## `jamPoll`

Wait for what guests did. With `people` (the `peopleRev` of an earlier answer), the wait also ends when the people change: who is here, who listens, and where each is (`state` here / playing / buffering / paused, the song's `id`, `positionMs` at the server's time `at`, and `diffMs`, how far from the host they measured themselves).

Parameters: `token`, `ack`, `wait`, `people`.

| Field | Type |
|---|---|
| `jam` | object |
| `jam.commands` | array |
| `jam.commands[]` | object |
| `jam.commands[].by` | string |
| `jam.commands[].id` | string |
| `jam.commands[].seq` | number |
| `jam.commands[].type` | string |
| `jam.guests` | number |
| `jam.listen` | boolean |
| `jam.now` | number |
| `jam.people` | array |
| `jam.peopleRev` | number |
| `jam.people[]` | object |
| `jam.people[].at` | number |
| `jam.people[].diffMs` | number |
| `jam.people[].id` | string |
| `jam.people[].name` | string |
| `jam.people[].positionMs` | number |
| `jam.people[].state` | string |

## `jamEnd`

End it: the link stops working.

Parameters: `token`.

| Field | Type |
|---|---|
| `jam` | object |

From 1.0, a field here may gain company but never goes away or changes type (see [STABILITY.md](../STABILITY.md)).
