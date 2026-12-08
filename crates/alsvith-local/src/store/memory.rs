use anyhow::{Result, ensure};
use rusqlite::params;
use serde::Serialize;
use uuid::Uuid;

use super::Store;

const MAX_SCOPE_BYTES: usize = 8 * 1024;
const MAX_TITLE_BYTES: usize = 256;
const MAX_TEXT_BYTES: usize = 16 * 1024;

/// An explicitly saved local note with UTC timestamps and a revision starting at 1.
#[derive(Debug, Serialize)]
pub struct MemoryEntry {
    pub id: Uuid,
    pub scope: String,
    pub title: String,
    pub text: String,
    pub created_at: String,
    pub updated_at: String,
    pub revision: i64,
}

impl Store {
    /// Saves a local note in an exact caller-supplied scope and returns its stable ID.
    ///
    /// Scope, title and text must contain non-whitespace text without NUL characters.
    /// The respective limits are 8 KiB, 256 bytes and 16 KiB of UTF-8.
    pub async fn memory_save(&self, scope: &str, title: &str, text: &str) -> Result<Uuid> {
        validate_note(scope, title, text)?;
        let id = Uuid::new_v4();
        let (scope, title, text) = (scope.to_owned(), title.to_owned(), text.to_owned());
        self.write(move |database| {
            database.execute(
                "INSERT INTO memory_entries (id, scope, title, text) VALUES (?1, ?2, ?3, ?4)",
                params![id.to_string(), scope, title, text],
            )?;
            Ok(id)
        })
        .await
    }

    /// Lists notes from this exact scope in newest creation order.
    /// Callers explicitly choose whether to use the returned text as context.
    pub async fn memory_list(&self, scope: &str) -> Result<Vec<MemoryEntry>> {
        self.list_memory(scope, -1).await
    }

    pub async fn recent_memory(&self, scope: &str, limit: u16) -> Result<Vec<MemoryEntry>> {
        self.list_memory(scope, i64::from(limit)).await
    }

    async fn list_memory(&self, scope: &str, limit: i64) -> Result<Vec<MemoryEntry>> {
        validate_scope(scope)?;
        let scope = scope.to_owned();
        self.read(move |database| {
            let mut statement = database.prepare(
                "SELECT id, title, text, created_at, updated_at, revision FROM memory_entries
                 WHERE scope = ?1 ORDER BY rowid DESC LIMIT ?2",
            )?;
            let rows = statement.query_map(params![&scope, limit], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })?;
            rows.map(|row| {
                let (id, title, text, created_at, updated_at, revision) = row?;
                Ok(MemoryEntry {
                    id: Uuid::parse_str(&id)?,
                    scope: scope.clone(),
                    title,
                    text,
                    created_at,
                    updated_at,
                    revision,
                })
            })
            .collect()
        })
        .await
    }

    /// Replaces a note's title and text within its scope without changing its ID.
    /// Uses the same limits as `memory_save` and increments the revision.
    pub async fn memory_edit(&self, scope: &str, id: Uuid, title: &str, text: &str) -> Result<()> {
        validate_note(scope, title, text)?;
        let (scope, title, text) = (scope.to_owned(), title.to_owned(), text.to_owned());
        self.write(move |database| {
            let changed = database.execute(
                "UPDATE memory_entries
                 SET title = ?3, text = ?4, updated_at = CURRENT_TIMESTAMP, revision = revision + 1
                 WHERE scope = ?1 AND id = ?2",
                params![scope, id.to_string(), title, text],
            )?;
            ensure!(
                changed == 1,
                "memory entry {id} does not exist in this scope"
            );
            Ok(())
        })
        .await
    }

    /// Deletes a note identified by both its exact scope and its ID.
    pub async fn memory_delete(&self, scope: &str, id: Uuid) -> Result<()> {
        validate_scope(scope)?;
        let scope = scope.to_owned();
        self.write(move |database| {
            let changed = database.execute(
                "DELETE FROM memory_entries WHERE scope = ?1 AND id = ?2",
                params![scope, id.to_string()],
            )?;
            ensure!(
                changed == 1,
                "memory entry {id} does not exist in this scope"
            );
            Ok(())
        })
        .await
    }
}

fn validate_scope(scope: &str) -> Result<()> {
    validate_field("scope", scope, MAX_SCOPE_BYTES)
}

fn validate_note(scope: &str, title: &str, text: &str) -> Result<()> {
    validate_scope(scope)?;
    validate_field("title", title, MAX_TITLE_BYTES)?;
    validate_field("text", text, MAX_TEXT_BYTES)
}

fn validate_field(name: &str, value: &str, max: usize) -> Result<()> {
    ensure!(
        value.len() <= max && !value.trim().is_empty() && !value.contains('\0'),
        "memory {name} must contain non-whitespace text, exclude NUL characters and fit in {max} bytes"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[tokio::test]
    async fn memory_edits_and_deletion_are_durable_and_exactly_scoped() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("state");
        let store = Store::open(&path).unwrap();
        let first = store
            .memory_save("workspace", "Title", "Old text")
            .await
            .unwrap();
        let newer = store
            .memory_save("workspace", "Second", "Other text")
            .await
            .unwrap();
        let other = store
            .memory_save("Workspace", "Title", "Isolated")
            .await
            .unwrap();
        let original = store.memory_list("workspace").await.unwrap();
        assert_eq!(
            original.iter().map(|note| note.id).collect::<Vec<_>>(),
            [newer, first]
        );
        assert_eq!(original[1].revision, 1);
        assert!(store.memory_list("workspace ").await.unwrap().is_empty());
        assert!(
            store
                .memory_edit("Workspace", first, "Title", "Wrong scope")
                .await
                .is_err()
        );
        assert!(store.memory_delete("Workspace", first).await.is_err());
        store
            .memory_edit("workspace", first, "Renamed", "Edited\nText")
            .await
            .unwrap();
        assert!(store.search("Edited").await.unwrap().is_empty());

        drop(store);
        let store = Store::open(&path).unwrap();
        let notes = store.memory_list("workspace").await.unwrap();
        assert_eq!(notes.len(), 2);
        let edited = &notes[1];
        assert_eq!(edited.id, first);
        assert_eq!(edited.scope, "workspace");
        assert_eq!(edited.title, "Renamed");
        assert_eq!(edited.text, "Edited\nText");
        assert_eq!(edited.created_at, original[1].created_at);
        assert_eq!(edited.revision, 2);
        assert_eq!(store.memory_list("Workspace").await.unwrap()[0].id, other);

        store.memory_delete("workspace", first).await.unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.memory_list("workspace").await.unwrap()[0].id, newer);
        assert_eq!(store.memory_list("workspace").await.unwrap().len(), 1);
        assert_eq!(
            store.memory_list("Workspace").await.unwrap()[0].text,
            "Isolated"
        );
        assert!(store.memory_delete("workspace", first).await.is_err());
        assert!(
            store
                .memory_edit("workspace", first, "Title", "Was deleted")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn memory_bounds_utf8_input_without_truncating_or_changing_notes() {
        let directory = tempdir().unwrap();
        let store = Store::open(&directory.path().join("state")).unwrap();
        let title = "é".repeat(MAX_TITLE_BYTES / 2);
        let text = "雪".repeat(MAX_TEXT_BYTES / 3) + "a";
        assert_eq!(text.len(), MAX_TEXT_BYTES);
        let scope = "w".repeat(MAX_SCOPE_BYTES);
        let id = store.memory_save(&scope, &title, &text).await.unwrap();
        assert!(
            store
                .memory_save(&format!("{scope}x"), &title, &text)
                .await
                .is_err()
        );
        assert!(
            store
                .memory_save(&scope, &format!("{title}x"), &text)
                .await
                .is_err()
        );
        assert!(
            store
                .memory_edit(&scope, id, "Good", &format!("{text}x"))
                .await
                .is_err()
        );
        assert!(store.memory_save("", "Good", "Good").await.is_err());
        assert!(store.memory_save("scope", " \t", "Good").await.is_err());
        assert!(store.memory_save("scope", "Good", " \n").await.is_err());
        assert!(store.memory_save("scope", "Good", "x\0y").await.is_err());
        let notes = store.memory_list(&scope).await.unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].title, title);
        assert_eq!(notes[0].text, text);
        assert_eq!(notes[0].revision, 1);
    }
}
