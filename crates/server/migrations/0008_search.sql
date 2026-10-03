-- Search and "what's new" (SPEC §7): what each viewer last saw of each page, one full-text table
-- per viewer key, the queue of pages whose derived rows a background job refreshes, and visits.
-- Everything here is derived from each viewer's own projection; readers always join the page's
-- live visibility, so a stale row can hide something but never show it (ADR-019, ADR-116).

-- One row per (viewer key, page the viewer could see when it was computed). The viewer key is
-- 'dm' for every DM, or a player's id as text. The hash covers the page's own projected content;
-- visible_changed_at moves only when that hash changes, and is the `updatedAt` the viewer sees.
CREATE TABLE viewer_page_state (
    viewer_key TEXT NOT NULL,
    page_seq INTEGER NOT NULL REFERENCES pages (seq) ON DELETE CASCADE,
    projection_hash BLOB NOT NULL CHECK (length(projection_hash) = 32),
    visible_changed_at INTEGER NOT NULL,
    PRIMARY KEY (viewer_key, page_seq)
) STRICT, WITHOUT ROWID;

CREATE INDEX viewer_page_state_by_page ON viewer_page_state (page_seq);
CREATE INDEX viewer_page_state_by_change ON viewer_page_state (viewer_key, visible_changed_at);

-- One FTS5 table per viewer key (ADR-038), `search_<slot>(title, body)` with rowid = pages.seq.
-- The tables are created on demand; their names only ever come from this integer slot.
CREATE TABLE search_slots (
    slot INTEGER PRIMARY KEY CHECK (slot BETWEEN 0 AND 1000000),
    viewer_key TEXT NOT NULL UNIQUE
) STRICT;

-- Pages whose derived rows the background job refreshes: widening and freshness only. Narrowing
-- happens in the write transaction (ADR-019, ADR-117).
CREATE TABLE derive_queue (
    page_seq INTEGER PRIMARY KEY REFERENCES pages (seq) ON DELETE CASCADE,
    queued_at INTEGER NOT NULL
) STRICT;

-- Every page that exists before this migration is derived once by the job at the next start.
INSERT INTO derive_queue (page_seq, queued_at) SELECT seq, 0 FROM pages;

-- Visits (ADR-039, ADR-119): the player's last recorded activity, when the current visit started,
-- and the point "New for you" counts from (NULL: everything is new).
ALTER TABLE users ADD COLUMN active_at INTEGER;
ALTER TABLE users ADD COLUMN visit_started_at INTEGER;
ALTER TABLE users ADD COLUMN feed_since INTEGER;
