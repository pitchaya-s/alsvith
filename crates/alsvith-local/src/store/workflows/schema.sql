CREATE TABLE IF NOT EXISTS workflow_runs (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    workspace TEXT,
    inputs TEXT NOT NULL,
    limits TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('active', 'paused', 'cancelled')),
    deadline_ms INTEGER,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
) STRICT;

CREATE TABLE IF NOT EXISTS workflow_tasks (
    run_id TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    goal_id TEXT UNIQUE REFERENCES goals(id) ON DELETE RESTRICT,
    planned_after TEXT NOT NULL,
    skipped TEXT,
    CHECK ((goal_id IS NULL) = (skipped IS NOT NULL)),
    PRIMARY KEY (run_id, key),
    UNIQUE (run_id, ordinal)
) STRICT;

CREATE TABLE IF NOT EXISTS workflow_history (
    run_id TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
    sequence INTEGER NOT NULL,
    action TEXT NOT NULL,
    recorded_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (run_id, sequence)
) STRICT;

CREATE TABLE IF NOT EXISTS workflow_outputs (
    run_id TEXT NOT NULL,
    task_key TEXT NOT NULL,
    name TEXT NOT NULL,
    path TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('text', 'markdown', 'json', 'binary')),
    sha256 TEXT,
    bytes BLOB,
    published_at TEXT,
    PRIMARY KEY (run_id, task_key, name),
    FOREIGN KEY (run_id, task_key) REFERENCES workflow_tasks(run_id, key) ON DELETE CASCADE,
    CHECK (
        (sha256 IS NULL AND bytes IS NULL AND published_at IS NULL)
        OR (sha256 IS NOT NULL AND length(sha256) = 64
            AND bytes IS NOT NULL AND length(bytes) <= 262144 AND published_at IS NOT NULL)
    )
) STRICT;

CREATE TABLE IF NOT EXISTS workflow_inputs (
    run_id TEXT NOT NULL,
    task_key TEXT NOT NULL,
    name TEXT NOT NULL,
    producer TEXT NOT NULL,
    output TEXT NOT NULL,
    PRIMARY KEY (run_id, task_key, name),
    FOREIGN KEY (run_id, task_key) REFERENCES workflow_tasks(run_id, key) ON DELETE CASCADE,
    FOREIGN KEY (run_id, producer, output) REFERENCES workflow_outputs(run_id, task_key, name) ON DELETE CASCADE
) STRICT;
CREATE INDEX IF NOT EXISTS workflow_inputs_output ON workflow_inputs(run_id, producer, output);

CREATE TABLE IF NOT EXISTS workflow_branches (
    run_id TEXT NOT NULL,
    task_key TEXT NOT NULL,
    producer TEXT,
    output TEXT,
    condition TEXT,
    verdict TEXT CHECK (verdict IN ('matched', 'different', 'invalid')),
    source_sha256 TEXT CHECK (length(source_sha256) = 64),
    detail TEXT,
    skipped TEXT,
    PRIMARY KEY (run_id, task_key),
    FOREIGN KEY (run_id, task_key) REFERENCES workflow_tasks(run_id, key) ON DELETE CASCADE,
    FOREIGN KEY (run_id, producer, output) REFERENCES workflow_outputs(run_id, task_key, name) ON DELETE CASCADE,
    CHECK ((condition IS NULL) = (producer IS NULL)),
    CHECK ((condition IS NULL) = (output IS NULL)),
    CHECK (condition IS NOT NULL OR skipped IS NOT NULL),
    CHECK (verdict IS NULL OR condition IS NOT NULL),
    CHECK ((verdict IS NULL) = (source_sha256 IS NULL)),
    CHECK ((verdict IS NULL) = (detail IS NULL))
) STRICT;
CREATE INDEX IF NOT EXISTS workflow_branches_output ON workflow_branches (run_id, producer, output);

CREATE VIEW IF NOT EXISTS goal_workflow_holds AS
SELECT task.goal_id AS id FROM workflow_tasks task
JOIN workflow_runs run ON run.id = task.run_id
WHERE run.state = 'paused' AND task.goal_id IS NOT NULL;
