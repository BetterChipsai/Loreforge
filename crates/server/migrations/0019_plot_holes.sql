-- The Plothole finder (ADR-162): a check a DM starts from the Assistant page. It reads pages of one
-- universe as a DM sees them, asks the Assistant's model about each changed page and the pages
-- connected to it, and keeps what the model reports. DM only; every DM sees every check.
-- A check is running only while the server that started it holds it: a 'running' row left by a
-- server that stopped is read as interrupted.
CREATE TABLE plot_hole_checks (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    universe_id BLOB NOT NULL REFERENCES universes (id) ON DELETE CASCADE,
    started_by BLOB REFERENCES users (id) ON DELETE SET NULL,
    -- 'changed': the pages changed after `since` (every page when NULL: no earlier finished check).
    -- 'all': every page of the universe.
    scope TEXT NOT NULL CHECK (scope IN ('changed', 'all')),
    since INTEGER,
    status TEXT NOT NULL CHECK (status IN ('running', 'done', 'stopped', 'failed', 'interrupted')),
    -- Why a check ended early: a fixed code, never text from the model or the model server.
    reason TEXT CHECK (reason IS NULL OR reason IN ('assistant_off', 'model_failed', 'cloud_limit')),
    pages_total INTEGER NOT NULL CHECK (pages_total >= 0),
    pages_done INTEGER NOT NULL DEFAULT 0 CHECK (pages_done >= 0),
    -- Pages the model gave no usable answer for.
    pages_failed INTEGER NOT NULL DEFAULT 0 CHECK (pages_failed >= 0),
    -- Pages left out because a check reads at most a fixed number.
    pages_left_out INTEGER NOT NULL DEFAULT 0 CHECK (pages_left_out >= 0),
    started_at INTEGER NOT NULL,
    finished_at INTEGER
) STRICT;
CREATE INDEX plot_hole_checks_by_universe ON plot_hole_checks (universe_id, started_at DESC);

-- What the model reported. `detail` names pages and maps in the Assistant's link forms
-- (`[[Title|page:<id>]]`, ADR-160), turned into links at read time only while the DM can see them.
-- `pages` is a JSON array of {"id", "title"}: the pages involved, with the titles they had then.
-- The ids are not foreign keys: a page may be trashed or deleted later, and then shows as words.
CREATE TABLE plot_hole_findings (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    check_id BLOB NOT NULL REFERENCES plot_hole_checks (id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('contradiction', 'timeline', 'knowledge', 'loose_end')),
    title TEXT NOT NULL,
    detail TEXT NOT NULL,
    pages TEXT NOT NULL CHECK (json_valid(pages) AND json_type(pages) = 'array'),
    dismissed_at INTEGER,
    UNIQUE (check_id, seq)
) STRICT;
