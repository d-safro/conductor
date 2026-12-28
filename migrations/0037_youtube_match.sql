-- Which YouTube Music video a song you don't have is, once a look at it has said it's that song
-- (src/catalog/sources.rs). Playing it again, or keeping it, goes straight to that video: no search, and none of the
-- other results looked at first.
CREATE TABLE youtube_match (
    key   TEXT PRIMARY KEY,  -- the song as the catalog knows it (dz-t-…)
    video TEXT NOT NULL,     -- the video's id
    at    INTEGER NOT NULL   -- when it was last found to be the song
);
