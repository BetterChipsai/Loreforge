-- How often processing of a map image has started (ADR-111). It is counted before the decode, so
-- an upload whose processing takes the server down (out of memory, say) is noticed at the next
-- start and failed, instead of being retried at every start for good.
ALTER TABLE map_images ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0);
