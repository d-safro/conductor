-- The album artist as each song's file spells it, so an album and its artist are called what most of their songs say
-- ("Pink Floyd" once its songs no longer say "pink floyd"). NULL until the file is read again: until then a song
-- goes along with what its album says.
ALTER TABLE track ADD COLUMN album_artist TEXT;
