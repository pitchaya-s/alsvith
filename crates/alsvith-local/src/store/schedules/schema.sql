CREATE TABLE IF NOT EXISTS schedules (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    workflow TEXT NOT NULL,
    scope TEXT NOT NULL,
    profile TEXT NOT NULL,
    workspace TEXT,
    definition TEXT NOT NULL CHECK (json_valid(definition)),
    binding TEXT NOT NULL CHECK (json_valid(binding)),
    state TEXT NOT NULL CHECK (state IN ('active', 'paused', 'blocked', 'finished', 'cancelled')),
    next_due_ms INTEGER,
    launches INTEGER NOT NULL DEFAULT 0 CHECK (launches >= 0),
    detail TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    CHECK (state IN ('finished', 'cancelled') OR next_due_ms IS NOT NULL)
) STRICT;

CREATE INDEX IF NOT EXISTS schedules_due ON schedules (next_due_ms, scope, profile)
WHERE state = 'active';

CREATE UNIQUE INDEX IF NOT EXISTS schedules_active_name ON schedules (scope, profile, name)
WHERE state IN ('active', 'paused', 'blocked');

CREATE TABLE IF NOT EXISTS schedule_history (
    sequence INTEGER PRIMARY KEY,
    schedule_id TEXT NOT NULL REFERENCES schedules(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    detail TEXT NOT NULL,
    due_ms INTEGER,
    coalesced_since_ms INTEGER,
    workflow_run_id TEXT,
    recorded_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (schedule_id, due_ms)
) STRICT;

CREATE INDEX IF NOT EXISTS schedule_history_by_schedule ON schedule_history (schedule_id, sequence);

CREATE INDEX IF NOT EXISTS schedule_history_launches ON schedule_history (schedule_id, sequence)
WHERE workflow_run_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS schedule_file_monitors (
    schedule_id TEXT PRIMARY KEY REFERENCES schedules(id) ON DELETE CASCADE,
    baseline_sha256 TEXT,
    pending_sha256 TEXT,
    first_seen_ms INTEGER,
    CHECK (first_seen_ms IS NOT NULL OR pending_sha256 IS NULL)
) STRICT;

CREATE TABLE IF NOT EXISTS schedule_file_events (
    sequence INTEGER PRIMARY KEY REFERENCES schedule_history(sequence) ON DELETE CASCADE,
    event TEXT NOT NULL CHECK (json_valid(event))
) STRICT;
