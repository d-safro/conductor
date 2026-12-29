-- Songs whose tags the next scan reads again though their files haven't changed. Now: those that couldn't be read
-- before (WMA, Opus saved as .ogg, a file with the wrong ending, one the drive gave an error for), which have no
-- artist at all, or no length. (Their size and time stay, so one that's moved meanwhile is still known by them.)
ALTER TABLE track ADD COLUMN reread INTEGER NOT NULL DEFAULT 0;
UPDATE track SET reread = 1 WHERE artist_name = '' OR duration_ms = 0;
