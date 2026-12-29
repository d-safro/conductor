-- When a song that's asked for was liked elsewhere (seconds): its heart here gets that date, not the day it arrived.
-- NULL: not known, or hearted here.
ALTER TABLE request_want ADD COLUMN starred_at INTEGER;
-- The songs Spotify sync has hearted for someone: one whose heart was taken off here since isn't hearted again.
CREATE TABLE spotify_heart (
    user_id   TEXT NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    track_id  TEXT NOT NULL,
    PRIMARY KEY (user_id, track_id)
) WITHOUT ROWID;
-- (so far: what its Liked Songs playlist has, all of it hearted by the last sync)
INSERT OR IGNORE INTO spotify_heart (user_id, track_id)
SELECT p.owner_id, e.track_id FROM playlist p JOIN playlist_entry e ON e.playlist_id = p.id JOIN user u ON u.id = p.owner_id
 WHERE p.comment = 'Synced from Spotify' AND p.name IN ('Liked Songs', 'Liked Songs (Spotify)');
