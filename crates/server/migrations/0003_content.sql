-- Universes, pages, tags, revisions and mention references (SPEC §3, §5.1, §7).
-- Audiences are an audience_kind plus a sorted JSON array of player ids for 'players' (ADR-013).

CREATE TABLE universes (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    name TEXT NOT NULL,
    summary TEXT,
    audience_kind TEXT NOT NULL CHECK (audience_kind IN ('dm', 'all', 'players')),
    audience_players TEXT CHECK (audience_players IS NULL OR json_valid(audience_players)),
    -- Pages reference universes and a universe may name a home page; SQLite resolves the
    -- circular reference when rows change, not when tables are created.
    home_page_id BLOB REFERENCES pages (id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    created_by BLOB REFERENCES users (id),
    updated_at INTEGER NOT NULL,
    CHECK ((audience_kind = 'players') = (audience_players IS NOT NULL))
) STRICT;

CREATE TABLE pages (
    -- A stable rowid for the per-viewer search tables (M7).
    seq INTEGER PRIMARY KEY,
    id BLOB NOT NULL UNIQUE CHECK (length(id) = 16),
    universe_id BLOB NOT NULL REFERENCES universes (id),
    -- Validated in the domain; no CHECK, so new kinds need no table rebuild (ADR-011).
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    slug TEXT NOT NULL,
    summary TEXT,
    parent_id BLOB REFERENCES pages (id),
    audience_kind TEXT NOT NULL CHECK (audience_kind IN ('dm', 'all', 'players')),
    audience_players TEXT CHECK (audience_players IS NULL OR json_valid(audience_players)),
    body TEXT NOT NULL CHECK (json_valid(body)),
    -- Kind-specific sheet data (M4).
    sheet TEXT CHECK (sheet IS NULL OR json_valid(sheet)),
    version INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    created_by BLOB REFERENCES users (id),
    updated_at INTEGER NOT NULL,
    updated_by BLOB REFERENCES users (id),
    deleted_at INTEGER,
    deleted_by BLOB REFERENCES users (id),
    CHECK ((audience_kind = 'players') = (audience_players IS NOT NULL))
) STRICT;

CREATE INDEX pages_by_universe ON pages (universe_id);
CREATE INDEX pages_by_parent ON pages (parent_id);
CREATE INDEX pages_in_trash ON pages (deleted_at) WHERE deleted_at IS NOT NULL;

CREATE TABLE tags (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    name TEXT NOT NULL,
    -- Lowercase name: tags match case-insensitively.
    name_key TEXT NOT NULL UNIQUE,
    player_visible INTEGER NOT NULL DEFAULT 0 CHECK (player_visible IN (0, 1)),
    created_at INTEGER NOT NULL
) STRICT;

CREATE TABLE page_tags (
    page_id BLOB NOT NULL REFERENCES pages (id) ON DELETE CASCADE,
    tag_id BLOB NOT NULL REFERENCES tags (id) ON DELETE CASCADE,
    PRIMARY KEY (page_id, tag_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX page_tags_by_tag ON page_tags (tag_id);

CREATE TABLE page_revisions (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    page_id BLOB NOT NULL REFERENCES pages (id) ON DELETE CASCADE,
    author_id BLOB REFERENCES users (id),
    created_at INTEGER NOT NULL,
    -- Autosaves by the same author within 10 minutes update the latest revision.
    updated_at INTEGER NOT NULL,
    snapshot TEXT NOT NULL CHECK (json_valid(snapshot))
) STRICT;

CREATE INDEX page_revisions_by_page ON page_revisions (page_id, created_at);

-- Mentions from one page to another, with the slot-local audience of the mention inside the
-- source (NULL kind = plain content). Readers always join the source's live visibility (ADR-019).
-- No foreign key on the target: a mention may name a page that was purged.
CREATE TABLE page_refs (
    source_page_id BLOB NOT NULL REFERENCES pages (id) ON DELETE CASCADE,
    target_page_id BLOB NOT NULL CHECK (length(target_page_id) = 16),
    slot_audience_kind TEXT CHECK (slot_audience_kind IS NULL OR slot_audience_kind IN ('dm', 'all', 'players')),
    slot_audience_players TEXT CHECK (slot_audience_players IS NULL OR json_valid(slot_audience_players)),
    PRIMARY KEY (source_page_id, target_page_id),
    CHECK ((slot_audience_kind IS 'players') = (slot_audience_players IS NOT NULL))
) STRICT, WITHOUT ROWID;

CREATE INDEX page_refs_by_target ON page_refs (target_page_id);
