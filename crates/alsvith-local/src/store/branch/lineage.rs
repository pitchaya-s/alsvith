use std::collections::{HashMap, HashSet};

use anyhow::{Result, ensure};
use serde::Serialize;
use uuid::Uuid;

use crate::session::user_prompt;

use super::super::{Store, session_exists};

#[derive(Debug, Serialize)]
pub struct BranchNode {
    pub id: Uuid,
    pub parent_session_id: Option<Uuid>,
    pub parent_sequence: Option<i64>,
    pub title: Option<String>,
    pub archived: bool,
    pub prompt: Option<String>,
    pub depth: usize,
}

impl Store {
    /// Lists related conversations in parent-before-child order.
    pub async fn session_tree(&self, id: Uuid) -> Result<Vec<BranchNode>> {
        self.read(move |database| {
            ensure!(session_exists(database, id)?, "session {id} does not exist");
            let mut statement = database.prepare(
                "WITH RECURSIVE family(id) AS (
                    SELECT ?1
                    UNION
                    SELECT s.parent_session_id FROM sessions AS s
                    JOIN family AS f ON s.id = f.id WHERE s.parent_session_id IS NOT NULL
                    UNION
                    SELECT s.id FROM sessions AS s JOIN family AS f ON s.parent_session_id = f.id
                 )
                 SELECT s.id, s.parent_session_id, s.parent_sequence, (
                     SELECT substr(json_extract(e.body, '$.text'), 1, 200) FROM conversation_events AS e
                     WHERE e.session_id = s.id AND e.seq > coalesce(s.parent_sequence, 0)
                       AND json_extract(e.body, '$.event') = 'user_message'
                     ORDER BY e.seq DESC LIMIT 1
                 ), o.title, o.archived_at IS NOT NULL
                 FROM family AS f JOIN sessions AS s ON s.id = f.id
                 LEFT JOIN session_organization AS o ON o.session_id = s.id ORDER BY s.rowid",
            )?;
            let mut rows = statement.query([id.to_string()])?;
            let mut entries = Vec::new();
            while let Some(row) = rows.next()? {
                let key: String = row.get(0)?;
                let parent: Option<String> = row.get(1)?;
                let prompt: Option<String> = row.get(3)?;
                let prompt = prompt
                    .as_deref()
                    .and_then(|text| {
                        user_prompt(text)
                            .lines()
                            .find(|line| !line.trim().is_empty())
                    })
                    .map(str::to_owned);
                entries.push(BranchNode {
                    id: Uuid::parse_str(&key)?,
                    parent_session_id: parent.as_deref().map(Uuid::parse_str).transpose()?,
                    parent_sequence: row.get(2)?,
                    title: row.get(4)?,
                    archived: row.get(5)?,
                    prompt,
                    depth: 0,
                });
            }
            order_tree(entries)
        })
        .await
    }
}

fn order_tree(entries: Vec<BranchNode>) -> Result<Vec<BranchNode>> {
    let count = entries.len();
    let ids: HashSet<_> = entries.iter().map(|entry| entry.id).collect();
    let mut children = HashMap::<Option<Uuid>, Vec<BranchNode>>::new();
    for entry in entries {
        let parent = entry
            .parent_session_id
            .filter(|parent| ids.contains(parent));
        children.entry(parent).or_default().push(entry);
    }
    let roots = children.remove(&None).unwrap_or_default();
    let mut pending: Vec<_> = roots.into_iter().rev().map(|entry| (0, entry)).collect();
    let mut ordered = Vec::with_capacity(count);
    while let Some((depth, mut entry)) = pending.pop() {
        if let Some(next) = children.remove(&Some(entry.id)) {
            pending.extend(next.into_iter().rev().map(|child| (depth + 1, child)));
        }
        entry.depth = depth;
        ordered.push(entry);
    }
    ensure!(ordered.len() == count, "session ancestry contains a cycle");
    Ok(ordered)
}
