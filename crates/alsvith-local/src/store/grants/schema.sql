CREATE TABLE IF NOT EXISTS approval_grants (
    id TEXT PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    request_id TEXT NOT NULL REFERENCES turn_queue(request_id) ON DELETE CASCADE,
    tool TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    summary TEXT NOT NULL,
    request_only INTEGER NOT NULL CHECK (request_only IN (0, 1)),
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL CHECK (expires_at > created_at),
    revoked_at INTEGER,
    uses INTEGER NOT NULL DEFAULT 0 CHECK (uses >= 0)
) STRICT;
CREATE INDEX IF NOT EXISTS approval_grants_active ON approval_grants (session_id, tool, fingerprint, expires_at)
    WHERE revoked_at IS NULL;
CREATE INDEX IF NOT EXISTS approval_grants_session ON approval_grants (session_id);
