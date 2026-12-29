-- When a song that's asked for was liked elsewhere (seconds): its heart here gets that date, not the day it arrived.
-- NULL: not known, or hearted here.
ALTER TABLE request_want ADD COLUMN starred_at INTEGER;
