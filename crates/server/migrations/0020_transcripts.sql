-- Transcripts of sessions (ADR-164). A DM adds the recordings of a session, one for each player,
-- and the speech-to-text module writes down what was said. DM only; every DM sees every transcript.
-- The sound itself is with the module, which knows a recording only by its id.
CREATE TABLE transcripts (
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    title TEXT NOT NULL,
    -- The session log it belongs to. A page in the trash shows as none.
    page_id BLOB REFERENCES pages (id) ON DELETE SET NULL,
    language TEXT NOT NULL CHECK (language IN ('de', 'en')),
    -- Whether the recordings stay after they were transcribed. Otherwise they go after a week.
    keep_audio INTEGER NOT NULL DEFAULT 0 CHECK (keep_audio IN (0, 1)),
    created_by BLOB REFERENCES users (id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX transcripts_by_page ON transcripts (page_id);

-- One player's recording. It is stored here once the module has it.
CREATE TABLE transcript_recordings (
    -- Its 32 hexadecimal digits are its name at the module.
    id BLOB PRIMARY KEY NOT NULL CHECK (length(id) = 16),
    transcript_id BLOB NOT NULL REFERENCES transcripts (id) ON DELETE CASCADE,
    speaker TEXT NOT NULL,
    file_name TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'done', 'failed')),
    -- Why it failed: a fixed code, never text from the module.
    problem TEXT CHECK (problem IS NULL OR problem IN ('unreadable', 'gpu_memory', 'gone', 'internal')),
    position_ms INTEGER NOT NULL DEFAULT 0 CHECK (position_ms >= 0),
    duration_ms INTEGER CHECK (duration_ms IS NULL OR duration_ms >= 0),
    has_audio INTEGER NOT NULL DEFAULT 1 CHECK (has_audio IN (0, 1)),
    added_at INTEGER NOT NULL,
    finished_at INTEGER
) STRICT;
CREATE INDEX transcript_recordings_by_transcript ON transcript_recordings (transcript_id, added_at);

CREATE TABLE transcript_lines (
    recording_id BLOB NOT NULL REFERENCES transcript_recordings (id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    start_ms INTEGER NOT NULL,
    end_ms INTEGER NOT NULL,
    text TEXT NOT NULL,
    edited INTEGER NOT NULL DEFAULT 0 CHECK (edited IN (0, 1)),
    PRIMARY KEY (recording_id, seq)
) STRICT, WITHOUT ROWID;
