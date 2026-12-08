CREATE TABLE IF NOT EXISTS branch_prompts (
    session_id TEXT NOT NULL,
    sequence INTEGER NOT NULL,
    prompt TEXT NOT NULL,
    has_sources INTEGER NOT NULL CHECK (has_sources IN (0, 1)),
    PRIMARY KEY (session_id, sequence),
    FOREIGN KEY (session_id, sequence) REFERENCES events(session_id, seq) ON DELETE CASCADE
) STRICT;
