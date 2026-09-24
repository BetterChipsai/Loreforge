-- Instance-wide key/value metadata (for example the instance id and schema notes).
CREATE TABLE instance_meta (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
) STRICT;
