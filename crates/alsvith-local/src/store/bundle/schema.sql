CREATE TABLE IF NOT EXISTS session_imports (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    source_session TEXT NOT NULL,
    through_sequence INTEGER NOT NULL CHECK (through_sequence >= 0),
    imported_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
) STRICT;
