-- Maps (SPEC §8): maps, their floors and overlays, pin groups, pins, and the images behind maps
-- and layers. Every element has its own audience; the effective audience is the intersection with
-- every container (INV-3): universe → map → layer, universe → map → group/floor → pin.

CREATE TABLE maps (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    universe_id BLOB NOT NULL REFERENCES universes (id),
    title TEXT NOT NULL,
    -- Rich text without images (ADR-110).
    description TEXT CHECK (description IS NULL OR json_valid(description)),
    -- What the legend calls the base image when the map has floors (e.g. "Surface").
    base_label TEXT,
    audience_kind TEXT NOT NULL CHECK (audience_kind IN ('dm', 'all', 'players')),
    audience_players TEXT CHECK (audience_players IS NULL OR json_valid(audience_players)),
    -- The region or site the map shows; that page then lists the map.
    depicts_page_id BLOB REFERENCES pages (id) ON DELETE SET NULL,
    -- Distance per base-image pixel, for a later measuring tool.
    scale_distance REAL CHECK (scale_distance IS NULL OR scale_distance > 0),
    scale_unit TEXT,
    -- The default view: a point in base-image pixels and a zoom relative to the native size.
    view_x REAL,
    view_y REAL,
    view_zoom REAL,
    created_at INTEGER NOT NULL,
    created_by BLOB REFERENCES users (id),
    updated_at INTEGER NOT NULL,
    updated_by BLOB REFERENCES users (id),
    CHECK ((audience_kind = 'players') = (audience_players IS NOT NULL)),
    CHECK ((scale_distance IS NULL) = (scale_unit IS NULL)),
    CHECK ((view_x IS NULL) = (view_y IS NULL) AND (view_x IS NULL) = (view_zoom IS NULL))
) STRICT;

CREATE INDEX maps_by_universe ON maps (universe_id);
CREATE INDEX maps_by_depicted ON maps (depicts_page_id) WHERE depicts_page_id IS NOT NULL;

-- Floors replace the base image (one at a time); overlays stack on top of it. Both are stretched
-- to the base image's bounds.
CREATE TABLE map_layers (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    map_id BLOB NOT NULL REFERENCES maps (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('floor', 'overlay')),
    name TEXT NOT NULL,
    audience_kind TEXT NOT NULL CHECK (audience_kind IN ('dm', 'all', 'players')),
    audience_players TEXT CHECK (audience_players IS NULL OR json_valid(audience_players)),
    default_on INTEGER NOT NULL CHECK (default_on IN (0, 1)),
    opacity REAL NOT NULL DEFAULT 1 CHECK (opacity >= 0 AND opacity <= 1),
    position INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    CHECK ((audience_kind = 'players') = (audience_players IS NOT NULL))
) STRICT;

CREATE INDEX map_layers_by_map ON map_layers (map_id, position);

CREATE TABLE pin_groups (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    map_id BLOB NOT NULL REFERENCES maps (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    color TEXT NOT NULL,
    icon TEXT NOT NULL,
    audience_kind TEXT NOT NULL CHECK (audience_kind IN ('dm', 'all', 'players')),
    audience_players TEXT CHECK (audience_players IS NULL OR json_valid(audience_players)),
    default_on INTEGER NOT NULL CHECK (default_on IN (0, 1)),
    position INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    CHECK ((audience_kind = 'players') = (audience_players IS NOT NULL))
) STRICT;

CREATE INDEX pin_groups_by_map ON pin_groups (map_id, position);

-- A pin sits on the base image (floor_id NULL) or on one floor. Deleting a floor deletes its pins;
-- deleting a group ungroups its pins after narrowing their audiences by the group's (ADR-110).
CREATE TABLE pins (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    map_id BLOB NOT NULL REFERENCES maps (id) ON DELETE CASCADE,
    -- Base-image pixels, origin top-left.
    x REAL NOT NULL CHECK (x >= 0),
    y REAL NOT NULL CHECK (y >= 0),
    label TEXT NOT NULL,
    show_label INTEGER NOT NULL CHECK (show_label IN (0, 1)),
    -- NULL: the group's, else the default.
    icon TEXT,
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
    CHECK ((audience_kind = 'players') = (audience_players IS NOT NULL)),
    CHECK (link_page_id IS NULL OR link_map_id IS NULL)
) STRICT;

CREATE INDEX pins_by_map ON pins (map_id);
CREATE INDEX pins_by_page ON pins (link_page_id) WHERE link_page_id IS NOT NULL;
CREATE INDEX pins_by_linked_map ON pins (link_map_id) WHERE link_map_id IS NOT NULL;
CREATE INDEX pins_by_floor ON pins (floor_id) WHERE floor_id IS NOT NULL;
CREATE INDEX pins_by_group ON pins (group_id) WHERE group_id IS NOT NULL;

-- The images behind a map (layer_id NULL) or a layer. Only re-encoded files are served: a
-- thumbnail, and the image itself up to 4096 px or else a 256 px tile pyramid (ADR-111). Files
-- live under DATA_DIR/maps/<id>/ and are named by id, never by anything a user sent. An owner
-- shows its one ready image; a new upload is processed in the background and swapped in when done.
CREATE TABLE map_images (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    map_id BLOB NOT NULL REFERENCES maps (id) ON DELETE CASCADE,
    layer_id BLOB REFERENCES map_layers (id) ON DELETE CASCADE,
    width INTEGER NOT NULL CHECK (width > 0),
    height INTEGER NOT NULL CHECK (height > 0),
    -- Known once processed: JPEG, or PNG when the image has transparency.
    format TEXT CHECK (format IS NULL OR format IN ('jpeg', 'png')),
    status TEXT NOT NULL CHECK (status IN ('processing', 'ready', 'failed')),
    -- Why processing failed (an error code).
    error TEXT,
    created_at INTEGER NOT NULL,
    created_by BLOB REFERENCES users (id),
    CHECK ((status = 'ready') = (format IS NOT NULL))
) STRICT;

CREATE INDEX map_images_by_map ON map_images (map_id);
CREATE INDEX map_images_by_layer ON map_images (layer_id) WHERE layer_id IS NOT NULL;
CREATE UNIQUE INDEX map_images_one_ready ON map_images (map_id, coalesce(layer_id, x''))
    WHERE status = 'ready';
