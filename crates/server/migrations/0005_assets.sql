-- Uploaded images and where they are used (SPEC §9). Only re-encoded files are kept, under
-- DATA_DIR/assets/<id>/; the uploaded original is never stored (ADR-106). Assets aren't deleted,
-- so a page or revision that names one can always rely on it.

CREATE TABLE assets (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    -- The uploaded file's name, cleaned; only the DM's library shows it. Never a path.
    filename TEXT NOT NULL,
    format TEXT NOT NULL CHECK (format IN ('jpeg', 'png')),
    -- The display file's size in pixels.
    width INTEGER NOT NULL CHECK (width > 0),
    height INTEGER NOT NULL CHECK (height > 0),
    created_at INTEGER NOT NULL,
    created_by BLOB REFERENCES users (id)
) STRICT;

CREATE INDEX assets_by_created ON assets (created_at);

-- A page's image (SPEC §5.1): a character's portrait, a cover for other kinds (ADR-105).
ALTER TABLE pages ADD COLUMN image_asset_id BLOB REFERENCES assets (id);
ALTER TABLE pages ADD COLUMN image_alt TEXT;

-- Where each asset is used: the page holding it, with the audience of the slot inside the page
-- (NULL kind = open to the whole page). Rewritten with the page in its write transaction; readers
-- join the page's live visibility, so a stale row can hide an image but never reveal one (ADR-019).
CREATE TABLE asset_refs (
    asset_id BLOB NOT NULL REFERENCES assets (id),
    page_id BLOB NOT NULL REFERENCES pages (id) ON DELETE CASCADE,
    slot_audience_kind TEXT CHECK (slot_audience_kind IS NULL OR slot_audience_kind IN ('dm', 'all', 'players')),
    slot_audience_players TEXT CHECK (slot_audience_players IS NULL OR json_valid(slot_audience_players)),
    PRIMARY KEY (asset_id, page_id),
    CHECK ((slot_audience_kind IS 'players') = (slot_audience_players IS NOT NULL))
) STRICT, WITHOUT ROWID;

CREATE INDEX asset_refs_by_page ON asset_refs (page_id);
