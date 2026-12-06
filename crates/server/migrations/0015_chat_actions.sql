-- The DM's chat can change the wiki (ADR-150). A change that would alter what players see waits
-- for the DM's click as a stored confirmation: a row of role 'action' in the conversation, in
-- order with the steps and the answers. 0014 reserved kind and content_json for this, but SQLite
-- cannot widen a CHECK, so the table is rebuilt once (nothing references messages).
--
-- action rows: tool = the tool the model called, text = the card's description (fixed templates
-- and database labels, never the model's words), content_json = the exact validated call
-- ({"v":1,"tool":..,"arguments":..}), which no view ever shows. state is the card's life:
-- pending, running (claimed by a click, the change is being made), confirmed, declined,
-- expired (a new message: outcome superseded; or past expires_at, also derived on read: outcome
-- timeout) or failed. For failed, outcome says why a confirmed change did not apply.
CREATE TABLE messages_new (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    conversation_id BLOB NOT NULL REFERENCES conversations (id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('user', 'assistant', 'step', 'action')),
    kind TEXT NOT NULL DEFAULT 'text' CHECK (kind IN ('text', 'confirm')),
    text TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'complete' CHECK (status IN ('complete', 'interrupted')),
    tool TEXT,
    label TEXT,
    target_kind TEXT CHECK (target_kind IS NULL OR target_kind IN ('page', 'map')),
    target_id BLOB CHECK (target_id IS NULL OR length(target_id) = 16),
    content_json TEXT CHECK (content_json IS NULL OR json_valid(content_json)),
    created_at INTEGER NOT NULL,
    state TEXT CHECK (state IS NULL OR state IN ('pending', 'running', 'confirmed', 'declined', 'expired', 'failed')),
    expires_at INTEGER,
    outcome TEXT CHECK (outcome IS NULL OR outcome IN ('conflict', 'notAllowed', 'invalid', 'internal', 'unknown', 'superseded', 'timeout')),
    UNIQUE (conversation_id, seq),
    CHECK ((role IN ('step', 'action')) = (tool IS NOT NULL)),
    CHECK ((role = 'action') = (kind = 'confirm')),
    CHECK ((role = 'action') = (state IS NOT NULL)),
    CHECK ((role = 'action') = (expires_at IS NOT NULL)),
    CHECK ((target_kind IS NULL) = (target_id IS NULL))
) STRICT;

INSERT INTO messages_new (id, conversation_id, seq, role, kind, text, status, tool, label,
                          target_kind, target_id, content_json, created_at)
SELECT id, conversation_id, seq, role, kind, text, status, tool, label,
       target_kind, target_id, content_json, created_at
FROM messages;

DROP TABLE messages;
ALTER TABLE messages_new RENAME TO messages;

CREATE INDEX messages_pending ON messages (conversation_id) WHERE state = 'pending';
