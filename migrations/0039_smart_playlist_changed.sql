-- When a smart playlist's songs last changed by themselves (its rules picked others): apps are told the later of
-- this and updated_at, which stays the time someone last changed the playlist (its picture's address has it).
ALTER TABLE playlist ADD COLUMN songs_changed_at INTEGER;
