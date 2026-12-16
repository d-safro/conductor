-- Playlists brought in by pasting a link (Spotify, Apple Music, Deezer, TIDAL): where each came from, so the same
-- link updates the same playlist (also once it's renamed here), and it can be kept up to date.
CREATE TABLE playlist_source (
    playlist_id  TEXT PRIMARY KEY REFERENCES playlist(id) ON DELETE CASCADE,
    user_id      TEXT NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    link         TEXT NOT NULL,              -- which playlist there: "spotify:playlist:<id>", "apple:playlist:us/pl.…"
    url          TEXT NOT NULL,              -- its address, to open it and to read it again
    service      TEXT NOT NULL,              -- spotify · apple · deezer · tidal
    title        TEXT NOT NULL DEFAULT '',   -- its name there, when last read
    songs        INTEGER NOT NULL DEFAULT 0, -- how many songs it had there
    have         INTEGER NOT NULL DEFAULT 0, -- how many of them were in the library
    ask          INTEGER NOT NULL DEFAULT 0, -- songs you don't have are asked for
    keep_synced  INTEGER NOT NULL DEFAULT 0, -- read again every link_sync_hours
    order_json   TEXT NOT NULL DEFAULT '[]', -- its songs in their order there: {"t": song here} or {"r": request}, so
                                             -- a song that arrives later goes to its place, not to the end
    synced_at    INTEGER NOT NULL DEFAULT 0,
    error        TEXT                        -- why the last update didn't work
);
CREATE UNIQUE INDEX playlist_source_link ON playlist_source(user_id, link);

-- Which request a song of another service became ("sp:<spotify id>", "n:<title>|<artist>" → "dz-t-<deezer id>"):
-- once it has arrived, importing the same playlist again finds it by this, whatever its file is called.
CREATE TABLE import_song (
    song_key     TEXT PRIMARY KEY,
    request_key  TEXT NOT NULL
);
