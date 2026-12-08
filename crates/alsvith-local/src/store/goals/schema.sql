CREATE TABLE IF NOT EXISTS goals (
    id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    profile TEXT NOT NULL,
    authority TEXT NOT NULL,
    spec TEXT NOT NULL,
    effort TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN (
        'active', 'paused', 'awaiting_verification', 'blocked', 'exhausted', 'completed', 'cancelled'
    )),
    turns INTEGER NOT NULL DEFAULT 0,
    current_request TEXT REFERENCES turn_queue(request_id) ON DELETE SET NULL,
    progress TEXT,
    detail TEXT,
    spent TEXT NOT NULL,
    deadline_ms INTEGER,
    priority INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS goals_status ON goals (profile, status, priority DESC);

CREATE TABLE IF NOT EXISTS goal_turns (
    request_id TEXT PRIMARY KEY REFERENCES turn_queue(request_id) ON DELETE CASCADE,
    goal_id TEXT NOT NULL REFERENCES goals(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    budget TEXT NOT NULL,
    UNIQUE (goal_id, ordinal)
) STRICT;

CREATE TABLE IF NOT EXISTS goal_history (
    goal_id TEXT NOT NULL REFERENCES goals(id) ON DELETE CASCADE,
    sequence INTEGER NOT NULL,
    status TEXT NOT NULL,
    request_id TEXT,
    detail TEXT NOT NULL,
    recorded_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (goal_id, sequence)
) STRICT;

CREATE TABLE IF NOT EXISTS goal_dependencies (
    goal_id TEXT NOT NULL REFERENCES goals(id) ON DELETE CASCADE,
    prerequisite_id TEXT NOT NULL REFERENCES goals(id) ON DELETE RESTRICT,
    CHECK (goal_id <> prerequisite_id),
    PRIMARY KEY (goal_id, prerequisite_id)
) STRICT;
CREATE INDEX IF NOT EXISTS goal_dependencies_prerequisite
    ON goal_dependencies (prerequisite_id);
