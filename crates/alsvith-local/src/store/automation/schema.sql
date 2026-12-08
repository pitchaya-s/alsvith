CREATE TABLE IF NOT EXISTS automation_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    source_key TEXT NOT NULL,
    scope TEXT NOT NULL,
    profile TEXT NOT NULL,
    recorded_ms INTEGER NOT NULL,
    session_id TEXT REFERENCES sessions(id) ON DELETE CASCADE,
    request_id TEXT,
    journal_sequence INTEGER,
    supervisor_id TEXT,
    UNIQUE (kind, source_key, scope, profile),
    CHECK ((session_id IS NULL) <> (supervisor_id IS NULL))
) STRICT;

CREATE INDEX IF NOT EXISTS automation_events_target ON automation_events (scope, profile, kind, id);
CREATE INDEX IF NOT EXISTS automation_events_session ON automation_events (session_id, scope, profile, kind, id);

CREATE TABLE IF NOT EXISTS schedule_event_subscriptions (
    schedule_id TEXT PRIMARY KEY REFERENCES schedules(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    session_filter TEXT,
    cursor INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS schedule_event_receipts (
    sequence INTEGER PRIMARY KEY REFERENCES schedule_history(sequence) ON DELETE CASCADE,
    schedule_id TEXT NOT NULL REFERENCES schedules(id) ON DELETE CASCADE,
    event_id INTEGER REFERENCES automation_events(id) ON DELETE SET NULL,
    include_event INTEGER NOT NULL CHECK (include_event IN (0, 1)),
    UNIQUE (schedule_id, event_id)
) STRICT;

CREATE INDEX IF NOT EXISTS schedule_event_receipts_event ON schedule_event_receipts (event_id);
CREATE INDEX IF NOT EXISTS schedule_history_by_workflow ON schedule_history (workflow_run_id)
WHERE workflow_run_id IS NOT NULL;
