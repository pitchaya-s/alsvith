CREATE TABLE IF NOT EXISTS workspace_edits (
    id TEXT PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    workspace TEXT NOT NULL,
    root_identity TEXT NOT NULL,
    batch TEXT NOT NULL,
    file_count INTEGER NOT NULL CHECK (file_count BETWEEN 1 AND 64),
    bytes INTEGER NOT NULL CHECK (bytes >= 0),
    max_entries INTEGER NOT NULL CHECK (max_entries >= 0),
    max_bytes INTEGER NOT NULL CHECK (max_bytes >= 0),
    applied INTEGER NOT NULL DEFAULT 0 CHECK (applied IN (0, 1)),
    acknowledged INTEGER NOT NULL DEFAULT 0 CHECK (acknowledged IN (0, 1)),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    restored_at TEXT
) STRICT;

CREATE INDEX IF NOT EXISTS workspace_edits_session ON workspace_edits (session_id);

CREATE TABLE IF NOT EXISTS workspace_edit_files (
    edit_id TEXT NOT NULL REFERENCES workspace_edits(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK (position BETWEEN 0 AND 63),
    path TEXT NOT NULL,
    original TEXT,
    original_mode INTEGER CHECK (original_mode BETWEEN 0 AND 4095),
    replacement_digest TEXT,
    replacement_mode INTEGER CHECK (replacement_mode BETWEEN 0 AND 511),
    PRIMARY KEY (edit_id, position),
    UNIQUE (edit_id, path),
    CHECK ((original IS NULL) = (original_mode IS NULL)),
    CHECK ((replacement_digest IS NULL) = (replacement_mode IS NULL)),
    CHECK (original IS NOT NULL OR replacement_digest IS NOT NULL)
) STRICT;

CREATE TABLE IF NOT EXISTS workspace_rewinds (
    session_id TEXT PRIMARY KEY NOT NULL,
    id TEXT NOT NULL,
    before_sequence INTEGER NOT NULL CHECK (before_sequence > 0),
    edit_ids TEXT NOT NULL CHECK (json_valid(edit_ids) AND json_type(edit_ids) = 'array'),
    batches TEXT NOT NULL CHECK (json_valid(batches) AND json_type(batches) = 'array'),
    FOREIGN KEY (session_id, id) REFERENCES pending_effects(session_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE IF NOT EXISTS workspace_rewind_conversations (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES workspace_rewinds(session_id) ON DELETE CASCADE,
    selection TEXT NOT NULL CHECK (json_valid(selection))
) STRICT;

CREATE TABLE IF NOT EXISTS workspace_redos (
    id TEXT PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    workspace TEXT NOT NULL,
    root_identity TEXT NOT NULL,
    before_sequence INTEGER NOT NULL CHECK (before_sequence > 0),
    edit_ids TEXT NOT NULL CHECK (json_valid(edit_ids) AND json_type(edit_ids) = 'array'),
    files TEXT NOT NULL CHECK (json_valid(files) AND json_type(files) = 'array'),
    bytes INTEGER NOT NULL CHECK (bytes >= 0),
    rewind_sequence INTEGER,
    FOREIGN KEY (session_id, rewind_sequence) REFERENCES events(session_id, seq) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS workspace_redos_session ON workspace_redos (session_id, rewind_sequence DESC);

CREATE INDEX IF NOT EXISTS events_workspace_revisions ON events (session_id, seq DESC)
WHERE json_extract(body, '$.event') IN ('workspace_rewound', 'workspace_redone', 'workspace_restorations_inherited')
   OR (json_extract(body, '$.event') = 'effect_acknowledged' AND json_extract(body, '$.restored') = 1);

CREATE INDEX IF NOT EXISTS events_workspace_edit_intents ON events (session_id, json_extract(body, '$.id'))
WHERE json_extract(body, '$.event') = 'tool_started'
  AND json_extract(body, '$.plan.effect') = 'workspace_edit';

DROP INDEX IF EXISTS events_restorations;
