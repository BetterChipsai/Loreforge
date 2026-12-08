-- DM recovery keys (ADR-157). One per account, stored only as SHA-256 like the one-time tokens
-- (ADR-031). A key is a standing credential like a password: only an active DM can use it, and
-- using it replaces it.
CREATE TABLE recovery_keys (
    user_id BLOB PRIMARY KEY NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    key_hash BLOB NOT NULL UNIQUE CHECK (length(key_hash) = 32),
    created_at INTEGER NOT NULL
) STRICT;
