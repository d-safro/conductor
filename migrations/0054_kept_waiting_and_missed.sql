-- When someone last asked to save the episode on the server: one saved after it was finished isn't cleaned away for
-- having been finished before.
ALTER TABLE episode ADD COLUMN pinned_at INTEGER NOT NULL DEFAULT 0;

-- Plays of songs that weren't in the library yet (Deezer ids "dz-t-…"): counted once the song is here.
CREATE TABLE play_waiting (
    user_id    TEXT NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    key        TEXT NOT NULL,
    played_at  INTEGER NOT NULL,
    client     TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (user_id, key, played_at)
);

-- The songs a mix's playlist was last filled with (NULL: filled before this was kept), to tell when they change.
ALTER TABLE mix_playlist ADD COLUMN songs_json TEXT;

-- Songs of the ListenBrainz list that Deezer couldn't be asked about: [[title, artist, album, seconds]], asked again.
ALTER TABLE discovery ADD COLUMN missed_json TEXT NOT NULL DEFAULT '[]';
