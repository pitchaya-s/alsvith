CREATE TABLE IF NOT EXISTS workspace_checkpoints (
    id TEXT PRIMARY KEY NOT NULL,
    workspace TEXT NOT NULL,
    root_identity TEXT NOT NULL,
    name TEXT NOT NULL,
    full_workspace INTEGER NOT NULL CHECK (full_workspace IN (0, 1)),
    git_head TEXT,
    paths INTEGER NOT NULL CHECK (paths >= 0),
    bytes INTEGER NOT NULL CHECK (bytes >= 0),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
) STRICT;

CREATE INDEX IF NOT EXISTS workspace_checkpoints_root ON workspace_checkpoints (workspace, root_identity);

CREATE TABLE IF NOT EXISTS workspace_checkpoint_objects (
    digest TEXT PRIMARY KEY NOT NULL,
    size INTEGER NOT NULL CHECK (size >= 0),
    content BLOB NOT NULL CHECK (length(content) = size)
) STRICT;

CREATE TABLE IF NOT EXISTS workspace_checkpoint_files (
    checkpoint_id TEXT NOT NULL REFERENCES workspace_checkpoints(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    digest TEXT REFERENCES workspace_checkpoint_objects(digest),
    mode INTEGER CHECK (mode BETWEEN 0 AND 511),
    PRIMARY KEY (checkpoint_id, path),
    CHECK ((digest IS NULL) = (mode IS NULL))
) STRICT;

CREATE INDEX IF NOT EXISTS workspace_checkpoint_files_digest ON workspace_checkpoint_files (digest);

CREATE TABLE IF NOT EXISTS workspace_checkpoint_restores (
    workspace TEXT PRIMARY KEY NOT NULL,
    id TEXT NOT NULL UNIQUE,
    target TEXT NOT NULL REFERENCES workspace_checkpoints(id),
    inverse TEXT NOT NULL REFERENCES workspace_checkpoints(id),
    prune INTEGER NOT NULL CHECK (prune IN (0, 1)),
    batches TEXT NOT NULL CHECK (json_valid(batches) AND json_type(batches) = 'array')
) STRICT;
