-- Hearting a ⬇ album downloads its songs and hearts the album once they're here, not each song (Spotify's "save
-- album": the album shows with your liked albums; Liked songs keeps only the songs you hearted).
ALTER TABLE request_want ADD COLUMN album INTEGER NOT NULL DEFAULT 0;
