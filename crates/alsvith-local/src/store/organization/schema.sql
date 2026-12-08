CREATE TABLE IF NOT EXISTS session_organization (
    session_id TEXT NOT NULL UNIQUE REFERENCES sessions(id) ON DELETE CASCADE,
    title TEXT,
    folder TEXT,
    tags TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags) AND json_type(tags) = 'array'),
    archived_at TEXT
) STRICT;

CREATE VIRTUAL TABLE IF NOT EXISTS session_organization_search
    USING fts5(title, folder, tags, content='session_organization');

CREATE TRIGGER IF NOT EXISTS session_organization_insert AFTER INSERT ON session_organization BEGIN
    INSERT INTO session_organization_search(rowid, title, folder, tags)
    VALUES (new.rowid, new.title, new.folder, new.tags);
END;
CREATE TRIGGER IF NOT EXISTS session_organization_update AFTER UPDATE OF title, folder, tags
    ON session_organization BEGIN
    INSERT INTO session_organization_search(session_organization_search, rowid, title, folder, tags)
    VALUES ('delete', old.rowid, old.title, old.folder, old.tags);
    INSERT INTO session_organization_search(rowid, title, folder, tags)
    VALUES (new.rowid, new.title, new.folder, new.tags);
END;
CREATE TRIGGER IF NOT EXISTS session_organization_delete AFTER DELETE ON session_organization BEGIN
    INSERT INTO session_organization_search(session_organization_search, rowid, title, folder, tags)
    VALUES ('delete', old.rowid, old.title, old.folder, old.tags);
END;
