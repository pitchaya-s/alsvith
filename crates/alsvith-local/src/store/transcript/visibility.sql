CREATE TABLE IF NOT EXISTS conversation_views (
    id TEXT PRIMARY KEY NOT NULL,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    opened_at INTEGER NOT NULL CHECK (opened_at >= 0),
    closed_through INTEGER CHECK (closed_through >= opened_at),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
) STRICT;

CREATE UNIQUE INDEX IF NOT EXISTS conversation_view_active
    ON conversation_views (session_id) WHERE closed_through IS NULL;
CREATE INDEX IF NOT EXISTS conversation_views_session
    ON conversation_views (session_id, opened_at DESC);

CREATE TABLE IF NOT EXISTS conversation_view_gaps (
    view_id TEXT NOT NULL REFERENCES conversation_views(id) ON DELETE CASCADE,
    first INTEGER NOT NULL CHECK (first > 0),
    last INTEGER NOT NULL CHECK (last >= first),
    PRIMARY KEY (view_id, first)
) STRICT, WITHOUT ROWID;

-- Each view has ordered, disjoint gaps. Only the nearest gap can contain the event.
CREATE VIEW IF NOT EXISTS conversation_events AS
    SELECT e.session_id, e.seq, e.body
    FROM events e
    WHERE e.seq > coalesce((
        SELECT g.last FROM conversation_view_gaps g
        WHERE g.view_id = (
            SELECT v.id FROM conversation_views v
            WHERE v.session_id = e.session_id AND v.closed_through IS NULL
        ) AND g.first <= e.seq
        ORDER BY g.first DESC LIMIT 1
    ), 0);
