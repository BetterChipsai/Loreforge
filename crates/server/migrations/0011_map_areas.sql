-- Areas (ADR-134): parts of a map drawn as a polygon, a rectangle or a circle, in base-image
-- pixels (origin top-left). Like a pin, an area sits on the base image (floor_id NULL) or on one
-- floor, may belong to a pin group and may lead to a page or another map. Deleting a floor deletes
-- its areas; deleting a group ungroups them after narrowing their audiences by the group's
-- (ADR-110).
CREATE TABLE map_areas (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    map_id BLOB NOT NULL REFERENCES maps (id) ON DELETE CASCADE,
    -- The shape in its wire form, read strictly (ADR-134):
    --   {"kind":"polygon","points":[{"x":…,"y":…},…]}
    --   {"kind":"rectangle","x":…,"y":…,"width":…,"height":…}
    --   {"kind":"circle","x":…,"y":…,"radius":…}
    shape TEXT NOT NULL CHECK (json_valid(shape)),
    label TEXT NOT NULL,
    show_label INTEGER NOT NULL CHECK (show_label IN (0, 1)),
    -- NULL: the group's, else the default.
    color TEXT,
    -- The pin-description rich-text profile (ADR-027).
    description TEXT CHECK (description IS NULL OR json_valid(description)),
    link_page_id BLOB REFERENCES pages (id) ON DELETE SET NULL,
    link_map_id BLOB REFERENCES maps (id) ON DELETE SET NULL,
    floor_id BLOB REFERENCES map_layers (id) ON DELETE CASCADE,
    group_id BLOB REFERENCES pin_groups (id),
    audience_kind TEXT NOT NULL CHECK (audience_kind IN ('dm', 'all', 'players')),
    audience_players TEXT CHECK (audience_players IS NULL OR json_valid(audience_players)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    CHECK (json_extract(shape, '$.kind') IN ('polygon', 'rectangle', 'circle')),
    CHECK ((audience_kind = 'players') = (audience_players IS NOT NULL)),
    CHECK (link_page_id IS NULL OR link_map_id IS NULL)
) STRICT;

CREATE INDEX map_areas_by_map ON map_areas (map_id);
CREATE INDEX map_areas_by_page ON map_areas (link_page_id) WHERE link_page_id IS NOT NULL;
CREATE INDEX map_areas_by_linked_map ON map_areas (link_map_id) WHERE link_map_id IS NOT NULL;
CREATE INDEX map_areas_by_floor ON map_areas (floor_id) WHERE floor_id IS NOT NULL;
CREATE INDEX map_areas_by_group ON map_areas (group_id) WHERE group_id IS NOT NULL;
