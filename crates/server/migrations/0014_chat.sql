-- Built-in AI chat (ADR-149): one owner's conversations with the assistant. Private to the owner.
-- A conversation is bound to the view it started under: bound_viewer is NULL for the owner's own
-- view, or the player id a DM was viewing as. bound_viewer is deliberately not a foreign key: it
-- only names whose view the conversation was held in, and never grants anything.
CREATE TABLE conversations (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    bound_viewer BLOB CHECK (bound_viewer IS NULL OR length(bound_viewer) = 16),
    title TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
CREATE INDEX conversations_by_owner ON conversations (user_id, updated_at DESC);

-- user: text is what the person typed. assistant: text is the model's answer. step: one tool
-- lookup (tool = tool name; label and target_* come from projected data only). Tool results are
-- never stored. seq orders rows inside a conversation. kind and content_json leave room for
-- structured parts later; C1 only writes kind 'text' and NULL content_json.
CREATE TABLE messages (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    conversation_id BLOB NOT NULL REFERENCES conversations (id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('user', 'assistant', 'step')),
    kind TEXT NOT NULL DEFAULT 'text' CHECK (kind IN ('text')),
    text TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'complete' CHECK (status IN ('complete', 'interrupted')),
    tool TEXT,
    label TEXT,
    -- A page or map id, not a foreign key: the target may be trashed or deleted later, and the
    -- step then only loses its link.
    target_kind TEXT CHECK (target_kind IS NULL OR target_kind IN ('page', 'map')),
    target_id BLOB CHECK (target_id IS NULL OR length(target_id) = 16),
    content_json TEXT CHECK (content_json IS NULL OR json_valid(content_json)),
    created_at INTEGER NOT NULL,
    UNIQUE (conversation_id, seq),
    CHECK ((role = 'step') = (tool IS NOT NULL)),
    CHECK ((target_kind IS NULL) = (target_id IS NULL))
) STRICT;
