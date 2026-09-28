-- Relations between pages (SPEC §5.3) and the gates sheets put on them (ADR-023).

-- One row per relation, read with the forward label from source to target. Kinds are validated
-- in the domain (no CHECK, so new kinds need no table rebuild). Relation writes never change
-- either page's version.
CREATE TABLE relations (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    source_page_id BLOB NOT NULL REFERENCES pages (id) ON DELETE CASCADE,
    target_page_id BLOB NOT NULL REFERENCES pages (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    -- Custom relations only: the labels read from each end.
    custom_label TEXT,
    custom_inverse TEXT,
    descriptor TEXT,
    -- The source's attitude toward the target, and the target's toward the source.
    attitude_forward INTEGER CHECK (attitude_forward BETWEEN -3 AND 3),
    attitude_backward INTEGER CHECK (attitude_backward BETWEEN -3 AND 3),
    -- In-world dates (SPEC §5.4) as JSON.
    since TEXT CHECK (since IS NULL OR json_valid(since)),
    until TEXT CHECK (until IS NULL OR json_valid(until)),
    -- The six notes, each with its own audience inside the relation's.
    notes TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(notes)),
    audience_kind TEXT NOT NULL CHECK (audience_kind IN ('dm', 'all', 'players')),
    audience_players TEXT CHECK (audience_players IS NULL OR json_valid(audience_players)),
    version INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    created_by BLOB REFERENCES users (id),
    updated_at INTEGER NOT NULL,
    updated_by BLOB REFERENCES users (id),
    CHECK (source_page_id <> target_page_id),
    CHECK ((audience_kind = 'players') = (audience_players IS NOT NULL))
) STRICT;

CREATE INDEX relations_by_source ON relations (source_page_id, kind);
CREATE INDEX relations_by_target ON relations (target_page_id, kind);
-- The same relation twice is refused (custom relations may repeat with other labels; symmetric
-- kinds in the other direction are checked by the domain).
CREATE UNIQUE INDEX relations_unique ON relations (source_page_id, target_page_id, kind) WHERE kind <> 'custom';

-- A page's gate on its relations of one kind at one end: the slot-local audience of the section
-- showing them (ADR-023). Rewritten with the page in the same transaction; no row means no gate.
-- Readers join the page's live visibility separately, so only slot-local audiences live here.
CREATE TABLE relation_gates (
    page_id BLOB NOT NULL REFERENCES pages (id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    side TEXT NOT NULL CHECK (side IN ('source', 'target')),
    audience_kind TEXT NOT NULL CHECK (audience_kind IN ('dm', 'all', 'players')),
    audience_players TEXT CHECK (audience_players IS NULL OR json_valid(audience_players)),
    PRIMARY KEY (page_id, kind, side),
    CHECK ((audience_kind = 'players') = (audience_players IS NOT NULL))
) STRICT, WITHOUT ROWID;
