-- Songs asked for can come from more places than Soulseek: YouTube Music (yt-dlp) and TIDAL (tiddl), fetched by
-- Conductor itself (src/catalog/sources.rs).
ALTER TABLE request ADD COLUMN source TEXT;                               -- where the file came from: soulseek · youtube · tidal (NULL: Soulseek, before this)
ALTER TABLE request ADD COLUMN youtube_tries INTEGER NOT NULL DEFAULT 0;  -- how often YouTube Music was asked without giving it (4: it has answered, no more)
ALTER TABLE request ADD COLUMN youtube_at INTEGER NOT NULL DEFAULT 0;     -- when it was asked last
ALTER TABLE request ADD COLUMN tidal_tries INTEGER NOT NULL DEFAULT 0;    -- the same for TIDAL
ALTER TABLE request ADD COLUMN tidal_at INTEGER NOT NULL DEFAULT 0;
