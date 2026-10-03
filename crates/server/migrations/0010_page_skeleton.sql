-- Every view of a universe's tree (page views, the tree, search and the home screen) reads these
-- columns of all the universe's pages. deleted_at is stored after the large body and sheet, so
-- reading it from the table walks each body's overflow pages. This covering index answers the
-- query on its own: about 35 ms became 6 ms at 5,000 pages (ADR-131). It starts with universe_id,
-- so it also serves every lookup the old universe index did.
CREATE INDEX pages_skeleton ON pages (
    universe_id, id, parent_id, kind, title, slug, audience_kind, audience_players, deleted_at
);
DROP INDEX pages_by_universe;
