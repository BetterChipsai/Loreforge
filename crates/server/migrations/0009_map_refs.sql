-- Maps named in a page's sheet (its map fields), rewritten with the page in its write transaction
-- like page_refs. Whether a map field shows is part of each viewer's projection hash (ADR-116), so
-- a map's audience change or deletion re-derives the pages naming it, and so does an audience
-- change of the universe the map belongs to (ADR-122). The rows only find pages to re-derive; no
-- content is read from them. No foreign key on the map: a deleted map's rows stay until the page
-- is saved again, where its field reads as empty.
CREATE TABLE page_map_refs (
    page_id BLOB NOT NULL REFERENCES pages (id) ON DELETE CASCADE,
    map_id BLOB NOT NULL CHECK (length(map_id) = 16),
    PRIMARY KEY (page_id, map_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX page_map_refs_by_map ON page_map_refs (map_id);

-- The pages that exist: every text value in a sheet that spells an existing map's id. Only map
-- fields hold map ids; anything else that happened to match would only re-derive a page more often.
INSERT OR IGNORE INTO page_map_refs (page_id, map_id)
SELECT p.id, m.id
FROM pages p
  JOIN json_tree(p.sheet) j
  JOIN maps m ON m.id = unhex(replace(j.atom, '-', ''))
WHERE p.sheet IS NOT NULL AND j.type = 'text' AND length(j.atom) = 36;

-- The derive job now stamps a page with the time of the event that queued it (ADR-123), and
-- search documents gained the names of options and relation kinds (ADR-124). Every page is derived
-- again, as of now: hashes are kept, so a viewer's `updatedAt` moves only where what they see
-- really changed (a map field that went stale before this migration), and every search document
-- is rewritten where it differs. This also replaces the time 0 that 0008 gave the pages it queued.
INSERT INTO derive_queue (page_seq, queued_at)
SELECT seq, CAST(unixepoch('subsec') * 1000 AS INTEGER) FROM pages WHERE true
ON CONFLICT (page_seq) DO UPDATE SET queued_at = excluded.queued_at;
