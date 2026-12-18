-- Song details fixed by hand (encore.tags): what was set, what it was before (to undo it), and whether it's in the
-- file's own tags or kept here because the file can't be written (then it's put over the file's tags at each scan).
CREATE TABLE tag_edit (
    track_id     TEXT PRIMARY KEY,
    fields_json  TEXT NOT NULL,                -- {"title": "…", "artist": "…", "track": 3, "year": null, …}
    before_json  TEXT NOT NULL,                -- the same fields as the file had them before the first edit
    in_file      INTEGER NOT NULL DEFAULT 0,
    user_id      TEXT,
    at           INTEGER NOT NULL
);

-- Songs whose details look wrong to Conductor but are fine as they are: left out of the list of songs to fix.
CREATE TABLE tag_ignore (
    track_id  TEXT PRIMARY KEY,
    at        INTEGER NOT NULL
);
