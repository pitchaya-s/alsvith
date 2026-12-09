use std::collections::HashSet;

use anyhow::{Result, ensure};
use rusqlite::Connection;
use serde::Serialize;
use uuid::Uuid;

use crate::session::SessionOrganization;

use super::{
    SESSION_TITLE, SessionFilter, Store, WorkspaceFilter, display_title, filter, organization,
};

const LIMIT: u32 = 50;

/// A message of one conversation that matches a search.
#[derive(Debug, Eq, PartialEq)]
pub struct MessageMatch {
    pub sequence: i64,
    pub role: MessageRole,
    pub excerpt: String,
}

/// Who wrote a message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MessageRole {
    User,
    /// A correction sent while the model was working.
    Steering,
    Model,
}

#[derive(Debug, Serialize)]
pub struct SearchHit {
    pub session_id: Uuid,
    pub title: String,
    /// Zero identifies matching session details. Positive sequences identify messages.
    pub sequence: i64,
    pub excerpt: String,
    pub organization: SessionOrganization,
}

impl Store {
    /// Returns each session once, with matching details ahead of transcript matches.
    pub async fn search(&self, query: &str) -> Result<Vec<SearchHit>> {
        self.search_in(query, WorkspaceFilter::Global.into()).await
    }

    pub async fn search_in(&self, query: &str, scope: SessionFilter) -> Result<Vec<SearchHit>> {
        let (words, prefixes) = search_queries(query)?;
        self.read(move |database| {
            let where_clause = filter::SESSION_FILTER;
            let metadata = format!(
                "SELECT s.id, {SESSION_TITLE}, 0,
                        snippet(session_organization_search, -1, '', '', '…', 18),
                        o.title, o.folder, o.tags, o.archived_at
                 FROM session_organization_search
                 JOIN session_organization o ON o.rowid = session_organization_search.rowid
                 JOIN sessions s ON s.id = o.session_id
                 WHERE session_organization_search MATCH :query AND {where_clause}
                 ORDER BY rank, s.updated_at DESC, s.rowid DESC LIMIT :limit"
            );
            let mut found = hits(database, &metadata, &prefixes, &scope)?;
            if found.len() == LIMIT as usize {
                return Ok(found);
            }

            // A single min aggregate takes the bare rowid from a matching best row.
            // Limit ranked sessions before generating excerpts.
            let messages = format!(
                "WITH best AS MATERIALIZED (
                    SELECT s.id AS session_id, session_search.rowid AS match_id, min(rank) AS score
                    FROM session_search JOIN sessions s ON s.id = session_search.session_id
                    JOIN conversation_events e ON e.session_id = s.id AND e.seq = session_search.sequence
                    LEFT JOIN session_organization o ON o.session_id = s.id
                    WHERE session_search MATCH :query AND {where_clause}
                    GROUP BY s.id ORDER BY score, match_id DESC LIMIT :limit
                 )
                 SELECT s.id, {SESSION_TITLE}, session_search.sequence,
                        snippet(session_search, 2, '', '', '…', 18),
                        o.title, o.folder, o.tags, o.archived_at
                 FROM session_search
                 JOIN best ON best.match_id = session_search.rowid
                 JOIN sessions s ON s.id = best.session_id
                 LEFT JOIN session_organization o ON o.session_id = s.id
                 WHERE session_search MATCH :query ORDER BY best.score, best.match_id DESC"
            );
            let seen: HashSet<_> = found.iter().map(|hit| hit.session_id).collect();
            found.extend(
                hits(database, &messages, &words, &scope)?
                    .into_iter()
                    .filter(|hit| !seen.contains(&hit.session_id))
                    .take(LIMIT as usize - found.len()),
            );
            Ok(found)
        })
        .await
    }

    /// Messages of the conversation shown in `session` that contain each word of `query` at the
    /// start of a word, newest first.
    pub async fn find_in_conversation(
        &self,
        session: Uuid,
        query: &str,
        limit: u32,
    ) -> Result<Vec<MessageMatch>> {
        let (_, prefixes) = search_queries(query)?;
        self.read(move |database| {
            let mut statement = database.prepare(
                "SELECT session_search.sequence, json_extract(e.body, '$.event'),
                        snippet(session_search, 2, '', '', '…', 16)
                 FROM session_search
                 JOIN conversation_events e
                   ON e.session_id = session_search.session_id AND e.seq = session_search.sequence
                 WHERE session_search MATCH ?1 AND session_search.session_id = ?2
                 ORDER BY session_search.sequence DESC LIMIT ?3",
            )?;
            let mut rows =
                statement.query(rusqlite::params![prefixes, session.to_string(), limit])?;
            let mut found = Vec::new();
            while let Some(row) = rows.next()? {
                let kind: String = row.get(1)?;
                found.push(MessageMatch {
                    sequence: row.get(0)?,
                    role: match kind.as_str() {
                        "user_message" => MessageRole::User,
                        "user_steering" => MessageRole::Steering,
                        _ => MessageRole::Model,
                    },
                    excerpt: row.get(2)?,
                });
            }
            Ok(found)
        })
        .await
    }

    /// Returns individual matching messages. A session may appear more than once.
    pub async fn search_messages_in(
        &self,
        query: &str,
        scope: SessionFilter,
    ) -> Result<Vec<SearchHit>> {
        let (words, _) = search_queries(query)?;
        self.read(move |database| {
            let where_clause = filter::SESSION_FILTER;
            let sql = format!(
                "SELECT s.id, {SESSION_TITLE}, session_search.sequence,
                        snippet(session_search, 2, '', '', '…', 18),
                        o.title, o.folder, o.tags, o.archived_at
                 FROM session_search
                 JOIN sessions s ON s.id = session_search.session_id
                 JOIN conversation_events e ON e.session_id = s.id AND e.seq = session_search.sequence
                 LEFT JOIN session_organization o ON o.session_id = s.id
                 WHERE session_search MATCH :query AND {where_clause} ORDER BY rank LIMIT :limit"
            );
            hits(database, &sql, &words, &scope)
        })
        .await
    }
}

fn search_queries(query: &str) -> Result<(String, String)> {
    ensure!(
        !query.trim().is_empty() && query.len() <= 300,
        "search query must contain text and be at most 300 bytes"
    );
    let terms: Vec<_> = query
        .split_whitespace()
        .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
        .collect();
    let words = terms.join(" AND ");
    let prefixes = format!("{}*", terms.join("* AND "));
    Ok((words, prefixes))
}

fn hits(
    database: &Connection,
    sql: &str,
    query: &str,
    scope: &SessionFilter,
) -> Result<Vec<SearchHit>> {
    let mut statement = database.prepare(sql)?;
    scope.bind(&mut statement)?;
    filter::bind(&mut statement, ":limit", &LIMIT)?;
    filter::bind(&mut statement, ":query", &query)?;
    let mut rows = statement.raw_query();
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let title: String = row.get(1)?;
        found.push(SearchHit {
            session_id: Uuid::parse_str(&id)?,
            title: display_title(&title),
            sequence: row.get(2)?,
            excerpt: row.get(3)?,
            organization: organization::read(row, 4)?,
        });
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use alsvith_core::{Completion, Event, EventBody, Journal};
    use tempfile::tempdir;

    use super::*;

    #[tokio::test]
    async fn repeated_matches_cannot_hide_another_session() -> Result<()> {
        let directory = tempdir()?;
        let store = Store::open(&directory.path().join("data"))?;
        let older = Uuid::new_v4();
        let frequent = Uuid::new_v4();
        for (id, title, reply, repeats) in [
            (
                older,
                "Planning archive",
                "Quarterly roadmap from the original discussion.",
                1,
            ),
            (frequent, "Weekly review", "Quarterly roadmap", LIMIT + 5),
        ] {
            let owner = store.acquire_session(id)?;
            owner
                .open(false, "fixture".into(), "fixture".into(), None)
                .await?;
            let run = Uuid::new_v4();
            let mut event = Event {
                session_id: id,
                run_id: run,
                sequence: None,
                body: EventBody::UserMessage {
                    text: title.into(),
                    images: Vec::new(),
                },
            };
            owner.append(&event).await?;
            event.body = EventBody::ModelFinished {
                response: Completion {
                    text: reply.into(),
                    ..Completion::default()
                },
                reasoning_summary: String::new(),
            };
            for _ in 0..repeats {
                owner.append(&event).await?;
            }
        }

        let hits = store.search("roadmap quarterly").await?;
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].session_id, frequent);
        assert_eq!(hits[1].session_id, older);
        assert_eq!(hits[1].title, "Planning archive");
        assert_eq!(hits[1].sequence, 2);
        assert!(hits[1].excerpt.contains("original discussion"));
        let messages = store
            .search_messages_in("roadmap quarterly", WorkspaceFilter::Global.into())
            .await?;
        assert_eq!(messages.len(), LIMIT as usize);
        assert!(messages.iter().all(|hit| hit.session_id == frequent));

        assert!(store.search("   ").await.is_err());
        assert!(store.search("unrelated").await?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn finding_in_a_conversation_lists_its_own_messages_newest_first() -> Result<()> {
        let directory = tempdir()?;
        let store = Store::open(&directory.path().join("data"))?;
        let shown = Uuid::new_v4();
        let other = Uuid::new_v4();
        for (id, texts) in [
            (
                shown,
                vec![
                    ("user", "Plan the roadmap for spring."),
                    ("model", "The roadmap has three steps."),
                    ("steering", "Keep the roadmap short."),
                    ("model", "Done."),
                ],
            ),
            (other, vec![("user", "Another roadmap entirely.")]),
        ] {
            let owner = store.acquire_session(id)?;
            owner
                .open(false, "fixture".into(), "fixture".into(), None)
                .await?;
            let run = Uuid::new_v4();
            for (role, text) in texts {
                let body = match role {
                    "user" => EventBody::UserMessage {
                        text: text.into(),
                        images: Vec::new(),
                    },
                    "steering" => EventBody::UserSteering {
                        request_id: Uuid::new_v4(),
                        text: text.into(),
                        check: None,
                    },
                    _ => EventBody::ModelFinished {
                        response: Completion {
                            text: text.into(),
                            ..Completion::default()
                        },
                        reasoning_summary: String::new(),
                    },
                };
                owner
                    .append(&Event {
                        session_id: id,
                        run_id: run,
                        sequence: None,
                        body,
                    })
                    .await?;
            }
        }

        // A word may be typed in part, and every word must appear.
        let found = store.find_in_conversation(shown, "road", 10).await?;
        let roles: Vec<_> = found.iter().map(|found| found.role).collect();
        assert_eq!(
            roles,
            [MessageRole::Steering, MessageRole::Model, MessageRole::User]
        );
        assert!(
            found
                .windows(2)
                .all(|pair| pair[0].sequence > pair[1].sequence)
        );
        assert!(found[2].excerpt.contains("spring"));
        let narrowed = store.find_in_conversation(shown, "roadmap spr", 10).await?;
        assert_eq!(narrowed.len(), 1);
        assert_eq!(narrowed[0].sequence, found[2].sequence);
        assert_eq!(store.find_in_conversation(shown, "road", 2).await?.len(), 2);
        assert!(
            store
                .find_in_conversation(shown, "entirely", 10)
                .await?
                .is_empty()
        );
        assert!(store.find_in_conversation(shown, "  ", 10).await.is_err());
        Ok(())
    }
}
