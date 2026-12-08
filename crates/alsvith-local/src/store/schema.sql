CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    scope TEXT NOT NULL,
    model TEXT NOT NULL,
    workspace TEXT,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    parent_session_id TEXT,
    parent_sequence INTEGER
);

CREATE TABLE events (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    body TEXT NOT NULL,
    PRIMARY KEY (session_id, seq)
);
CREATE INDEX events_context_checkpoints ON events (session_id, seq DESC)
WHERE json_extract(body, '$.event') = 'context_checkpoint';

CREATE VIRTUAL TABLE session_search USING fts5(session_id UNINDEXED, sequence UNINDEXED, text);

CREATE TABLE pending_effects (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    description TEXT NOT NULL,
    PRIMARY KEY (session_id, id)
);

CREATE TABLE memory_entries (
    id TEXT PRIMARY KEY,
    scope TEXT NOT NULL,
    title TEXT NOT NULL,
    text TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    revision INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX memory_entries_scope ON memory_entries (scope);

CREATE TABLE turn_queue (
    request_id TEXT PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    profile TEXT NOT NULL,
    input TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN (
        'queued', 'running', 'completed', 'blocked', 'cancelled', 'failed',
        'needs_reconciliation', 'interrupted'
    )),
    first_sequence INTEGER,
    last_sequence INTEGER,
    detail TEXT,
    cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK (cancel_requested IN (0, 1))
);
CREATE INDEX turn_queue_session_status ON turn_queue (session_id, status);
CREATE UNIQUE INDEX turn_queue_running ON turn_queue (session_id) WHERE status = 'running';

CREATE TABLE waiting_reviews (
    id TEXT PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL,
    sequence INTEGER NOT NULL,
    request_id TEXT NOT NULL REFERENCES turn_queue(request_id) ON DELETE CASCADE,
    approved INTEGER CHECK (approved IN (0, 1)),
    FOREIGN KEY (session_id, sequence) REFERENCES events(session_id, seq) ON DELETE CASCADE
);
CREATE INDEX waiting_reviews_session ON waiting_reviews (session_id, sequence);
CREATE INDEX waiting_reviews_request ON waiting_reviews (request_id);
