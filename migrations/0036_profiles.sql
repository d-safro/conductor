-- People's own pictures and names (encore.account).
--
-- Nothing that is here changes: every account starts with no name of its own (apps show its username) and the
-- picture drawn from its username, as before.

ALTER TABLE user ADD COLUMN display_name TEXT NOT NULL DEFAULT '';
ALTER TABLE user ADD COLUMN avatar_path TEXT;            -- its file's name in <data>/avatars; NULL: the drawn picture
ALTER TABLE user ADD COLUMN avatar_changed_at INTEGER;   -- when it last changed (ms); the token apps cache by comes from it
