-- AI agent access (ADR-142): the shared runtime module-state store and read-only API tokens for
-- the MCP endpoint.
--
-- `modules` holds one row per optional module the DM can switch on at runtime. There is no CHECK
-- on `key` (the set of modules is validated in code) and an absent row means `not_installed`.
-- Agent access uses the key 'agent_access': 'installed' is on, anything else is off. Default off.
CREATE TABLE modules (
    key TEXT PRIMARY KEY NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('not_installed', 'installing', 'installed', 'failed', 'uninstalling')),
    updated_at INTEGER NOT NULL
) STRICT;

-- A token lets an agent read the wiki as its owner, with the owner's live role. Only the SHA-256
-- of the secret is stored (ADR-031). Revoking a token deletes its row.
CREATE TABLE api_tokens (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    token_hash BLOB NOT NULL UNIQUE CHECK (length(token_hash) = 32),
    -- A sorted JSON array; only "read" exists for now.
    scopes TEXT NOT NULL CHECK (json_valid(scopes)),
    tool_set TEXT NOT NULL CHECK (tool_set IN ('full', 'minimal')),
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    last_used_at INTEGER
) STRICT;
CREATE INDEX api_tokens_by_user ON api_tokens (user_id);
