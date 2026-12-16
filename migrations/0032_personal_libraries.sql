-- Personal libraries: one set of files, a library per account.
--
-- Nothing that is here changes: every account there is keeps the "shared" library (all the music the server had
-- before this, and whatever is copied in or fetched for accounts that share it), with its hearts, plays and
-- playlists as they are. An account made with its "own" library sees only the songs it added (`user_track`).
-- A song fetched only for accounts with their own library is `personal`: it stays out of the shared library, and
-- anyone else has it once they add it too. The file is the same one for everybody.

ALTER TABLE user ADD COLUMN library_mode TEXT NOT NULL DEFAULT 'shared';   -- shared | own
ALTER TABLE track ADD COLUMN personal INTEGER NOT NULL DEFAULT 0;
CREATE INDEX track_personal ON track(id) WHERE personal = 1;

-- The songs in an account's library beyond the shared one: every song of an account with its own library, and the
-- personal songs an account that shares the library added.
CREATE TABLE user_track (
    user_id   TEXT NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    track_id  TEXT NOT NULL,
    added_at  INTEGER NOT NULL,
    PRIMARY KEY (user_id, track_id)
) WITHOUT ROWID;
CREATE INDEX user_track_track ON user_track(track_id);

-- Hearting a song (or rating it 4 or 5) puts it in your library, however the heart got there: an app, an import,
-- a sync, a download that arrived. (Songs already in the shared library need no row for accounts that share it.)
CREATE TRIGGER user_track_liked_new AFTER INSERT ON annotation
WHEN NEW.item_kind = 'track' AND (NEW.starred_at IS NOT NULL OR NEW.rating >= 4)
BEGIN
    INSERT OR IGNORE INTO user_track (user_id, track_id, added_at)
    SELECT NEW.user_id, t.id, CAST(strftime('%s', 'now') AS INTEGER)
      FROM track t JOIN user u ON u.id = NEW.user_id
     WHERE t.id = NEW.item_id AND (u.library_mode = 'own' OR t.personal = 1);
END;

CREATE TRIGGER user_track_liked AFTER UPDATE OF starred_at, rating ON annotation
WHEN NEW.item_kind = 'track'
 AND ((NEW.starred_at IS NOT NULL AND OLD.starred_at IS NULL) OR (NEW.rating >= 4 AND OLD.rating < 4))
BEGIN
    INSERT OR IGNORE INTO user_track (user_id, track_id, added_at)
    SELECT NEW.user_id, t.id, CAST(strftime('%s', 'now') AS INTEGER)
      FROM track t JOIN user u ON u.id = NEW.user_id
     WHERE t.id = NEW.item_id AND (u.library_mode = 'own' OR t.personal = 1);
END;

-- Hearting an album puts its songs in your library.
CREATE TRIGGER user_track_album_liked_new AFTER INSERT ON annotation
WHEN NEW.item_kind = 'album' AND NEW.starred_at IS NOT NULL
BEGIN
    INSERT OR IGNORE INTO user_track (user_id, track_id, added_at)
    SELECT NEW.user_id, t.id, CAST(strftime('%s', 'now') AS INTEGER)
      FROM track t JOIN user u ON u.id = NEW.user_id
     WHERE t.album_id = NEW.item_id AND t.missing_since IS NULL AND (u.library_mode = 'own' OR t.personal = 1);
END;

CREATE TRIGGER user_track_album_liked AFTER UPDATE OF starred_at ON annotation
WHEN NEW.item_kind = 'album' AND NEW.starred_at IS NOT NULL AND OLD.starred_at IS NULL
BEGIN
    INSERT OR IGNORE INTO user_track (user_id, track_id, added_at)
    SELECT NEW.user_id, t.id, CAST(strftime('%s', 'now') AS INTEGER)
      FROM track t JOIN user u ON u.id = NEW.user_id
     WHERE t.album_id = NEW.item_id AND t.missing_since IS NULL AND (u.library_mode = 'own' OR t.personal = 1);
END;
