use std::collections::HashSet;

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

pub(super) const UNFINISHED: &str =
    "(SELECT 1 FROM goal_dependencies d JOIN goals p ON p.id = d.prerequisite_id
      WHERE d.goal_id = g.id AND p.status <> 'completed')";

/// Replace a single goal's edges inside the caller's immediate transaction.
pub(super) fn replace(db: &Connection, goal: Uuid, prerequisites: &[Uuid]) -> Result<()> {
    ensure!(
        prerequisites.len() <= 64,
        "a goal supports up to 64 prerequisites"
    );
    let unique: HashSet<_> = prerequisites.iter().collect();
    ensure!(
        unique.len() == prerequisites.len(),
        "prerequisite IDs must be unique"
    );
    ensure!(!unique.contains(&goal), "a goal cannot depend on itself");
    super::super::workflows::artifacts::require_producers(db, goal, prerequisites)?;
    super::super::workflows::branches::require_producer(db, goal, prerequisites)?;

    let goal = goal.to_string();
    let proposed = serde_json::to_string(prerequisites)?;
    let missing: Option<String> = db
        .query_row(
            "SELECT proposed.value FROM json_each(?1) proposed
             WHERE NOT EXISTS (SELECT 1 FROM goals WHERE id = proposed.value)
             LIMIT 1",
            [&proposed],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(missing) = missing {
        anyhow::bail!("prerequisite goal {missing} does not exist");
    }

    let cyclic: bool = db.query_row(
        "WITH RECURSIVE upstream(id) AS (
            SELECT value FROM json_each(?1)
            UNION
            SELECT d.prerequisite_id FROM goal_dependencies d JOIN upstream u ON d.goal_id = u.id
         )
         SELECT EXISTS (SELECT 1 FROM upstream WHERE id = ?2)",
        params![proposed, goal],
        |row| row.get(0),
    )?;
    ensure!(
        !cyclic,
        "these prerequisites would create a dependency cycle"
    );

    db.execute("DELETE FROM goal_dependencies WHERE goal_id = ?1", [&goal])?;
    db.execute(
        "INSERT INTO goal_dependencies (goal_id, prerequisite_id)
         SELECT ?1, value FROM json_each(?2)",
        params![goal, proposed],
    )?;
    Ok(())
}

pub(in crate::store) fn ensure_deletable(db: &Connection, goal: &str) -> Result<()> {
    let dependent: Option<String> = db
        .query_row(
            "SELECT goal_id FROM goal_dependencies WHERE prerequisite_id = ?1 LIMIT 1",
            [goal],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(dependent) = dependent {
        anyhow::bail!(
            "goal {dependent} depends on this session. Remove the dependency before deleting it"
        );
    }
    Ok(())
}
