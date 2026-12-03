-- OAuth 2.1 for /mcp (ADR-151). A grant is an api_tokens row that has a client; a NULL client_id
-- is a token someone pasted into an agent. client_id, resource and grant_expires_at are all NULL
-- or all set; the repository functions are the only writers.
CREATE TABLE oauth_clients (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 240),
    redirect_uris TEXT NOT NULL CHECK (json_valid(redirect_uris) AND json_type(redirect_uris) = 'array'),
    created_at INTEGER NOT NULL,
    last_used_at INTEGER
) STRICT;
CREATE INDEX oauth_clients_by_age ON oauth_clients (last_used_at, created_at);

ALTER TABLE api_tokens ADD COLUMN client_id BLOB REFERENCES oauth_clients (id) ON DELETE CASCADE;
ALTER TABLE api_tokens ADD COLUMN resource TEXT;
-- The three move together: the check keeps a half-written grant (one that would never be purged,
-- or a manual token with a resource) from existing.
ALTER TABLE api_tokens ADD COLUMN grant_expires_at INTEGER
    CHECK ((client_id IS NULL) = (grant_expires_at IS NULL) AND (client_id IS NULL) = (resource IS NULL));
-- The access token a refresh replaced stays good for a few minutes, so parallel workers of one app
-- that still hold it do not fail and then replay the retired refresh token (which would revoke
-- the grant). It carries the scopes of the current access token. Both are NULL or both set.
ALTER TABLE api_tokens ADD COLUMN prev_token_hash BLOB CHECK (prev_token_hash IS NULL OR length(prev_token_hash) = 32);
ALTER TABLE api_tokens ADD COLUMN prev_expires_at INTEGER CHECK ((prev_token_hash IS NULL) = (prev_expires_at IS NULL));
CREATE INDEX api_tokens_by_prev_hash ON api_tokens (prev_token_hash) WHERE prev_token_hash IS NOT NULL;
-- What the current access token may do when a refresh narrowed it; scopes keeps what the person
-- granted. NULL = same as scopes.
ALTER TABLE api_tokens ADD COLUMN access_scopes TEXT CHECK (access_scopes IS NULL OR json_valid(access_scopes));
-- What the replaced access token may still do: the scopes it and the refresh that replaced it both
-- held, so a later wider refresh does not widen it. NULL when there is no previous token.
ALTER TABLE api_tokens ADD COLUMN prev_access_scopes TEXT CHECK (prev_access_scopes IS NULL OR json_valid(prev_access_scopes));
CREATE INDEX api_tokens_by_client ON api_tokens (client_id) WHERE client_id IS NOT NULL;

CREATE TABLE oauth_codes (
    code_hash BLOB PRIMARY KEY NOT NULL CHECK (length(code_hash) = 32),
    client_id BLOB NOT NULL REFERENCES oauth_clients (id) ON DELETE CASCADE,
    user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    redirect_uri TEXT NOT NULL,
    scopes TEXT NOT NULL CHECK (json_valid(scopes)),
    code_challenge TEXT NOT NULL CHECK (length(code_challenge) = 43),
    resource TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at INTEGER,
    grant_id BLOB REFERENCES api_tokens (id) ON DELETE SET NULL
) STRICT;
CREATE INDEX oauth_codes_by_user ON oauth_codes (user_id);
CREATE INDEX oauth_codes_by_expiry ON oauth_codes (expires_at);
-- Deleting a client (cascade) or a grant (set null) finds its codes by these.
CREATE INDEX oauth_codes_by_client ON oauth_codes (client_id);
CREATE INDEX oauth_codes_by_grant ON oauth_codes (grant_id) WHERE grant_id IS NOT NULL;

CREATE TABLE oauth_refresh_tokens (
    token_hash BLOB PRIMARY KEY NOT NULL CHECK (length(token_hash) = 32),
    grant_id BLOB NOT NULL REFERENCES api_tokens (id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at INTEGER
) STRICT;
CREATE INDEX oauth_refresh_by_grant ON oauth_refresh_tokens (grant_id, created_at);
