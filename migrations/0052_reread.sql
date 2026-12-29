-- Songs whose tags are read again though their files haven't changed. (Their size and time stay, so one that's moved
-- meanwhile is still known by them.)
-- 1, at the next scan: those that couldn't be read before (WMA, Opus saved as .ogg, a file with the wrong ending, one
-- the drive gave an error for), which have no artist at all, or no length.
-- 2, some at each scan: all others, for their other artists. A big library isn't read again in one go for those.
ALTER TABLE track ADD COLUMN reread INTEGER NOT NULL DEFAULT 0;
UPDATE track SET reread = CASE WHEN artist_name = '' OR duration_ms = 0 THEN 1 ELSE 2 END;
-- A song whose file names several artists, each by itself: all of them, as a list of {"id", "name"}. NULL: only the
-- one in artist_name, which is the first.
ALTER TABLE track ADD COLUMN artists TEXT;
