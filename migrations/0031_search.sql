-- Finding a song by its words (search.rs). One row a song once its lyrics were read: from the file (its tags, a
-- .lrc beside it) or, when it has none, from what was looked up online (lyrics_cache). `body` is the plain text
-- ('' = no lyrics); `stamp` is what it was read from (the file's time and the online lookup's), so a change is
-- read again.
CREATE TABLE lyrics_text (
    id        INTEGER PRIMARY KEY,
    track_id  TEXT NOT NULL UNIQUE,
    stamp     TEXT NOT NULL,
    body      TEXT NOT NULL
);

-- The words of each, folded (lower case, no accents, no punctuation) by search::fold before they go in, so the
-- index and a search agree on what a word is. Only the index is kept here; the text is in lyrics_text (same id).
CREATE VIRTUAL TABLE lyrics_fts USING fts5(words, content='', contentless_delete=1, tokenize='unicode61');

-- Every word in the lyrics with how many songs have it: what a misspelt word is corrected against.
CREATE VIRTUAL TABLE lyrics_vocab USING fts5vocab(lyrics_fts, 'row');
