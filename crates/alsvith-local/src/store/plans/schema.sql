CREATE TABLE IF NOT EXISTS session_plans (
    request_id TEXT PRIMARY KEY NOT NULL REFERENCES turn_queue(request_id) ON DELETE CASCADE,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    previous TEXT REFERENCES session_plans(request_id) ON DELETE CASCADE,
    draft_sequence INTEGER,
    execution TEXT UNIQUE REFERENCES turn_queue(request_id),
    discarded INTEGER NOT NULL DEFAULT 0 CHECK (discarded IN (0, 1)),
    FOREIGN KEY (session_id, draft_sequence) REFERENCES events(session_id, seq) ON DELETE CASCADE,
    CHECK (execution IS NULL OR (draft_sequence IS NOT NULL AND discarded = 0))
) STRICT;
CREATE INDEX IF NOT EXISTS session_plans_session ON session_plans (session_id);
CREATE INDEX IF NOT EXISTS session_plans_previous ON session_plans (previous);
