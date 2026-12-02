-- Revisions made by an AI agent (ADR-146). `via_token_id` is a plain id, not a foreign key: it
-- groups one agent's edits and survives the token being revoked, expiring or its owner being
-- demoted. `via_token_name` is the token's name when the revision was written, so the history
-- still reads "via Laptop" afterwards. Both are NULL for a person's own edits and for every
-- revision that existed before this migration. `author_id` stays the token's owner.
ALTER TABLE page_revisions ADD COLUMN via_token_id BLOB CHECK (via_token_id IS NULL OR length(via_token_id) = 16);
ALTER TABLE page_revisions ADD COLUMN via_token_name TEXT;
