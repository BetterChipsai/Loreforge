-- The Assistant's model on a server of the DM's own (ADR-161): the model the DM picked from the
-- list compiled into Loreforge (its key, so an update can move a key to a new tag or retire it),
-- and the address of a model server on another computer. One row at most; without it the default
-- model runs on this server's own model server.
CREATE TABLE assistant_local (
    id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    model TEXT NOT NULL CHECK (length(model) BETWEEN 1 AND 64),
    -- `http://host:port/`, checked when saved; NULL for this server's own model server.
    remote_url TEXT CHECK (remote_url IS NULL OR length(remote_url) BETWEEN 1 AND 300),
    updated_at INTEGER NOT NULL
) STRICT;
