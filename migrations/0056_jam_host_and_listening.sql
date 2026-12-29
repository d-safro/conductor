-- What a restart shouldn't forget about an Ensemble: whether friends may listen on their own devices (forgotten, it
-- read as "turned off", and their music stopped), and which of the host's devices it's on (its id; '' for one started
-- by an app that doesn't say).
ALTER TABLE jam ADD COLUMN listen INTEGER NOT NULL DEFAULT 0;
ALTER TABLE jam ADD COLUMN host_device TEXT NOT NULL DEFAULT '';
