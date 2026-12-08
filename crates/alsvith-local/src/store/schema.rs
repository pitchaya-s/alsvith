use anyhow::{Context, Result};
use rusqlite::{Connection, TransactionBehavior};

const SCHEMA: &str = include_str!("schema.sql");
const GOAL_SCHEMA: &str = include_str!("goals/schema.sql");
const WORKFLOW_SCHEMA: &str = include_str!("workflows/schema.sql");
const SCHEDULE_SCHEMA: &str = include_str!("schedules/schema.sql");
const HOLD_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS run_holds (
        request_id TEXT PRIMARY KEY REFERENCES turn_queue(request_id) ON DELETE CASCADE
    ) STRICT;";
const AUTOMATION_SCHEMA: &str = include_str!("automation/schema.sql");
const ACTIVITY_INDEX: &str = "CREATE INDEX IF NOT EXISTS turn_queue_delegation_parent
    ON turn_queue(json_extract(input, '$.delegation.parent_session'), session_id)
    WHERE json_extract(input, '$.delegation.parent_session') IS NOT NULL";
const SESSION_PARENT_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS sessions_parent ON sessions(parent_session_id)";
const SESSION_PRESET_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS session_presets (
        session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        preset TEXT NOT NULL CHECK(json_valid(preset))
    ) STRICT;";
const PLAN_SCHEMA: &str = include_str!("plans/schema.sql");
const GRANT_SCHEMA: &str = include_str!("grants/schema.sql");
const EDIT_SCHEMA: &str = include_str!("edits/schema.sql");
const CHECKPOINT_SCHEMA: &str = include_str!("checkpoints/schema.sql");
const BRANCH_SCHEMA: &str = include_str!("branch/schema.sql");
const BUNDLE_SCHEMA: &str = include_str!("bundle/schema.sql");
const ORGANIZATION_SCHEMA: &str = include_str!("organization/schema.sql");
const VISIBILITY_SCHEMA: &str = include_str!("transcript/visibility.sql");
const QUESTION_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS waiting_questions (
        id TEXT PRIMARY KEY NOT NULL,
        session_id TEXT NOT NULL,
        request_id TEXT NOT NULL REFERENCES turn_queue(request_id) ON DELETE CASCADE,
        sequence INTEGER NOT NULL,
        reply_sequence INTEGER,
        FOREIGN KEY (session_id, sequence) REFERENCES events(session_id, seq) ON DELETE CASCADE,
        FOREIGN KEY (session_id, reply_sequence) REFERENCES events(session_id, seq) ON DELETE CASCADE
    ) STRICT;
    CREATE INDEX IF NOT EXISTS waiting_questions_request ON waiting_questions (request_id, sequence);";

pub(super) fn initialize(database: &mut Connection) -> Result<()> {
    let has_extensions: bool = database.query_row(
        "SELECT (SELECT count(*) = 37 FROM sqlite_schema WHERE type = 'table'
         AND name IN ('run_holds', 'goals', 'goal_turns', 'goal_history', 'goal_dependencies',
                      'workflow_runs', 'workflow_tasks', 'workflow_history',
                      'workflow_outputs', 'workflow_inputs', 'workflow_branches', 'schedules', 'schedule_history',
                      'schedule_file_monitors', 'schedule_file_events', 'automation_events',
                      'schedule_event_subscriptions', 'schedule_event_receipts', 'session_presets',
                      'waiting_questions', 'session_plans', 'approval_grants',
                      'workspace_edits', 'workspace_edit_files', 'workspace_rewinds', 'workspace_redos', 'branch_prompts',
                      'workspace_checkpoints', 'workspace_checkpoint_objects', 'workspace_checkpoint_files', 'workspace_checkpoint_restores',
                      'session_organization', 'session_organization_search', 'session_imports',
                      'conversation_views', 'conversation_view_gaps', 'workspace_rewind_conversations'))
         AND (SELECT count(*) = 9 FROM sqlite_schema WHERE type = 'index'
              AND name IN ('turn_queue_delegation_parent', 'sessions_parent', 'events_workspace_revisions',
                           'events_workspace_edit_intents', 'workspace_redos_session',
                           'workspace_checkpoints_root', 'workspace_checkpoint_files_digest',
                           'conversation_view_active', 'conversation_views_session'))
         AND (SELECT count(*) = 3 FROM sqlite_schema WHERE type = 'trigger'
              AND name IN ('session_organization_insert', 'session_organization_update',
                           'session_organization_delete'))
         AND EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'view' AND name = 'conversation_events')",
        [],
        |row| row.get(0),
    )?;
    if has_extensions {
        return validate(database);
    }

    let transaction = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Another process can initialize the empty store before this writer takes its lock.
    if has_tables(&transaction)? {
        validate(&transaction)?;
    } else {
        transaction.execute_batch(SCHEMA)?;
    }
    transaction.execute_batch(HOLD_SCHEMA)?;
    transaction.execute_batch(GOAL_SCHEMA)?;
    transaction.execute_batch(WORKFLOW_SCHEMA)?;
    transaction.execute_batch(SCHEDULE_SCHEMA)?;
    transaction.execute_batch(AUTOMATION_SCHEMA)?;
    transaction.execute_batch(SESSION_PRESET_SCHEMA)?;
    transaction.execute_batch(QUESTION_SCHEMA)?;
    transaction.execute_batch(PLAN_SCHEMA)?;
    transaction.execute_batch(GRANT_SCHEMA)?;
    transaction.execute_batch(EDIT_SCHEMA)?;
    transaction.execute_batch(CHECKPOINT_SCHEMA)?;
    transaction.execute_batch(BRANCH_SCHEMA)?;
    transaction.execute_batch(BUNDLE_SCHEMA)?;
    transaction.execute_batch(ORGANIZATION_SCHEMA)?;
    transaction.execute_batch(VISIBILITY_SCHEMA)?;
    transaction.execute_batch(ACTIVITY_INDEX)?;
    transaction.execute_batch(SESSION_PARENT_INDEX)?;
    transaction.commit()?;
    Ok(())
}

fn has_tables(database: &Connection) -> Result<bool> {
    Ok(database.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table')",
        [],
        |row| row.get(0),
    )?)
}

pub(super) fn validate(database: &Connection) -> Result<()> {
    database
        .prepare(
            "SELECT s.parent_session_id, s.parent_sequence, e.body, f.sequence, p.description,
                m.revision, q.cancel_requested, w.approved
         FROM sessions s, events e INDEXED BY events_context_checkpoints, session_search f,
              pending_effects p, memory_entries m, turn_queue q, waiting_reviews w
         WHERE json_extract(e.body, '$.event') = 'context_checkpoint' LIMIT 0",
        )
        .context(
            "data directory uses a different storage layout. Use --data-dir with a new directory",
        )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_holds_without_replacing_existing_sessions() -> Result<()> {
        let mut database = Connection::open_in_memory()?;
        database.execute_batch(SCHEMA)?;
        database.execute(
            "INSERT INTO sessions (id, scope, model) VALUES ('existing', 'scope', 'model')",
            [],
        )?;
        initialize(&mut database)?;
        initialize(&mut database)?;
        let model: String = database.query_row(
            "SELECT model FROM sessions WHERE id = 'existing'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(model, "model");
        let holds: u32 =
            database.query_row("SELECT count(*) FROM run_holds", [], |row| row.get(0))?;
        assert_eq!(holds, 0);
        Ok(())
    }

    #[test]
    fn installs_goals_in_the_existing_queue_database() -> Result<()> {
        let mut database = Connection::open_in_memory()?;
        database.pragma_update(None, "foreign_keys", "ON")?;
        database.execute_batch(SCHEMA)?;
        database.execute_batch(HOLD_SCHEMA)?;
        database.execute(
            "INSERT INTO sessions (id, scope, model) VALUES ('session', 'scope', 'model')",
            [],
        )?;
        database.execute(
            "INSERT INTO turn_queue (request_id, session_id, profile, input, status)
             VALUES ('request', 'session', 'general', '{}', 'running')",
            [],
        )?;
        database.execute("INSERT INTO run_holds (request_id) VALUES ('request')", [])?;
        initialize(&mut database)?;
        initialize(&mut database)?;
        let held: String = database.query_row(
            "SELECT q.status FROM turn_queue q JOIN run_holds h ON h.request_id = q.request_id",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(held, "running");
        let goals: u32 = database.query_row("SELECT count(*) FROM goals", [], |row| row.get(0))?;
        assert_eq!(goals, 0);
        Ok(())
    }

    #[test]
    fn installs_dependency_links_without_replacing_an_existing_goal() -> Result<()> {
        let mut database = Connection::open_in_memory()?;
        database.pragma_update(None, "foreign_keys", "ON")?;
        initialize(&mut database)?;
        database.execute_batch(
            "DROP TABLE goal_dependencies;
             INSERT INTO sessions (id, scope, model) VALUES ('goal', 'recipient', 'model');
             INSERT INTO goals (id, profile, authority, spec, effort, status, spent, priority)
               VALUES ('goal', 'general', 'authority', '{}', 'null', 'paused', '{}', 5);
             INSERT INTO goal_history (goal_id, sequence, status, detail)
               VALUES ('goal', 1, 'paused', 'User pause');",
        )?;
        initialize(&mut database)?;
        initialize(&mut database)?;
        let retained: i32 = database.query_row(
            "SELECT g.priority FROM goals g JOIN goal_history h ON h.goal_id = g.id
             WHERE g.status = 'paused' AND h.detail = 'User pause'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(retained, 5);
        let links: u32 =
            database.query_row("SELECT count(*) FROM goal_dependencies", [], |row| {
                row.get(0)
            })?;
        assert_eq!(links, 0);
        Ok(())
    }

    #[test]
    fn installs_workflow_tables_without_replacing_prior_goal_state() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.pragma_update(None, "foreign_keys", "ON")?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch(HOLD_SCHEMA)?;
        db.execute_batch(GOAL_SCHEMA)?;
        db.execute_batch(
            "INSERT INTO sessions (id, scope, model) VALUES ('previous', 'scope', 'model');
             INSERT INTO goals (id, profile, authority, spec, effort, status, spent, priority)
                VALUES ('previous', 'general', 'authority', '{}', 'null', 'active', '{}', 5);",
        )?;
        initialize(&mut db)?;
        initialize(&mut db)?;
        let (status, held): (String, bool) = db.query_row(
            "SELECT g.status, EXISTS (SELECT 1 FROM goal_workflow_holds h WHERE h.id = g.id)
             FROM goals g WHERE g.id = 'previous'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(status, "active");
        assert!(!held);
        Ok(())
    }
}
