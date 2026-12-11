use std::{
    fs::{self, File, OpenOptions, TryLockError},
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, ErrorCode, OpenFlags, TransactionBehavior};
use serde::Serialize;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::session::SessionOrganization;

mod activity;
mod automation;
mod branch;
mod bundle;
pub(crate) mod checkpoints;
mod delegation;
mod editor;
pub(crate) mod edits;
mod events;
mod filter;
pub(crate) mod goals;
mod grants;
mod journal;
mod maintenance;
mod memory;
mod operator;
mod organization;
mod plans;
mod presets;
mod questions;
pub(crate) mod queue;
mod reviews;
pub mod schedules;
mod schema;
mod search;
mod session;
mod transcript;
pub mod workflows;

pub(crate) use activity::{ActivityScope, TaskRow};
pub use branch::BranchNode;
pub(crate) use delegation::SavedDelegation;
pub use delegation::{ChildResult, ChildSession};
pub use editor::EditorSession;
pub use edits::{EditState, SavedEdit};
pub(crate) use events::{EventCursor, PAGE_SIZE as EVENT_PAGE_SIZE};
pub use filter::{SessionFilter, WorkspaceFilter};
pub use goals::GoalControl;
pub use maintenance::{StoreBackup, StoreReport, StoreRestore};
pub use memory::MemoryEntry;
pub use organization::SessionDetails;
pub use presets::{SessionPreset, SessionTarget};
pub(crate) use questions::PendingQuestion;
pub(crate) use reviews::{JournalReviewer, PendingReview};
pub use search::{MessageMatch, MessageRole, SearchHit};
pub(crate) use session::RecoveryHistory;
pub use session::{PendingEffect, ResumeBlocker, SessionHistory, SessionOwner, SessionState};
pub(crate) use transcript::ConversationSelection;
pub use transcript::{
    ConversationPreview, ConversationReceipt, ConversationTarget, ForkDraft, ForkPoint,
    SavedConversationView, TranscriptPage, TranscriptPosition,
};

const SESSION_TITLE: &str = "coalesce((
    SELECT title FROM session_organization WHERE session_id = s.id
), (
    SELECT substr(json_extract(g.spec, '$.objective'), 1, 180) FROM goals g WHERE g.id = s.id
), (
    SELECT substr(json_extract(e.body, '$.text'), 1, 180) FROM conversation_events e
    WHERE e.session_id = s.id AND json_extract(e.body, '$.event') = 'user_message'
    ORDER BY e.seq LIMIT 1
), (
    SELECT substr(json_extract(q.input, '$.prompt'), 1, 180) FROM turn_queue q
    WHERE q.session_id = s.id AND (q.first_sequence IS NULL OR EXISTS (
        SELECT 1 FROM conversation_events e WHERE e.session_id = s.id AND e.seq = q.first_sequence
    )) ORDER BY q.rowid LIMIT 1
), 'New conversation')";

const BUSY_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone)]
pub struct Store {
    writer: Arc<Mutex<Connection>>,
    reader: Arc<Mutex<Connection>>,
    directory: PathBuf,
}

#[derive(Debug, Serialize)]
pub struct SessionInfo {
    pub id: Uuid,
    pub title: String,
    pub model: String,
    pub workspace: Option<String>,
    pub last_event_at: String,
    pub organization: SessionOrganization,
    /// The source session ID, retained if that session is later deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<Uuid>,
    /// The source sequence of the branch's final inherited turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_sequence: Option<i64>,
}

struct SessionLease {
    _lock: File,
}

impl Store {
    pub fn open(directory: &Path) -> Result<Self> {
        private_directory(directory)?;
        private_directory(&directory.join("locks"))?;
        let database_path = directory.join("sessions.sqlite3");
        private_file(&database_path)?;
        let mut writer = Connection::open(&database_path)?;
        writer.busy_timeout(BUSY_TIMEOUT)?;
        writer.pragma_update(None, "synchronous", "FULL")?;
        writer.pragma_update(None, "foreign_keys", "ON")?;
        writer.pragma_update(None, "secure_delete", "ON")?;
        schema::initialize(&mut writer)?;
        enable_wal(&writer)?;
        let reader = Connection::open_with_flags(&database_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        reader.busy_timeout(BUSY_TIMEOUT)?;
        Ok(Self {
            writer: Arc::new(Mutex::new(writer)),
            reader: Arc::new(Mutex::new(reader)),
            directory: directory.to_path_buf(),
        })
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub(crate) fn acquire_background_supervisor(&self) -> Result<File> {
        let lease = private_file(&self.directory.join("queue-supervisor.lock"))?;
        match lease.try_lock() {
            Ok(()) => Ok(lease),
            Err(TryLockError::WouldBlock) => {
                bail!("a queue supervisor is already active in this data directory")
            }
            Err(TryLockError::Error(error)) => {
                Err(error).context("acquire the queue supervisor lease")
            }
        }
    }

    fn lock(&self, session: Uuid) -> Result<SessionLease> {
        self.try_lock_session(session)?
            .with_context(|| format!("session {session} is already active"))
    }

    fn try_lock_session(&self, session: Uuid) -> Result<Option<SessionLease>> {
        let file = private_file(&self.directory.join("locks").join(session.to_string()))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(SessionLease { _lock: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error).context("lock session"),
        }
    }

    pub async fn sessions(&self, limit: u32) -> Result<Vec<SessionInfo>> {
        self.sessions_in(limit, WorkspaceFilter::Global).await
    }

    pub async fn sessions_in(
        &self,
        limit: u32,
        filter: WorkspaceFilter,
    ) -> Result<Vec<SessionInfo>> {
        self.list_sessions(limit, filter.into(), Vec::new()).await
    }

    pub async fn list_sessions(
        &self,
        limit: u32,
        scope: SessionFilter,
        preferred: Vec<Uuid>,
    ) -> Result<Vec<SessionInfo>> {
        let preferred = serde_json::to_string(&preferred)?;
        self.read(move |database| {
            let filter = filter::SESSION_FILTER;
            let mut statement = database.prepare(&format!(
                "SELECT s.id, s.model, s.workspace, s.updated_at,
                 {SESSION_TITLE}, s.parent_session_id, s.parent_sequence,
                 o.title, o.folder, o.tags, o.archived_at
                 FROM sessions s LEFT JOIN session_organization o ON o.session_id = s.id
                 WHERE {filter}
                 ORDER BY (s.id IN (SELECT value FROM json_each(:preferred))) DESC,
                          s.updated_at DESC, s.rowid DESC LIMIT :limit"
            ))?;
            scope.bind(&mut statement)?;
            filter::bind(&mut statement, ":limit", &limit)?;
            filter::bind(&mut statement, ":preferred", &preferred)?;
            let mut rows = statement.raw_query();
            let mut sessions = Vec::new();
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                let title: String = row.get(4)?;
                let parent: Option<String> = row.get(5)?;
                sessions.push(SessionInfo {
                    id: Uuid::parse_str(&id)?,
                    model: row.get(1)?,
                    workspace: row.get(2)?,
                    last_event_at: row.get(3)?,
                    title: display_title(&title),
                    parent_session_id: parent.as_deref().map(Uuid::parse_str).transpose()?,
                    parent_sequence: row.get(6)?,
                    organization: organization::read(row, 7)?,
                });
            }
            Ok(sessions)
        })
        .await
    }

    pub async fn delete(&self, session: Uuid) -> Result<()> {
        let lease = self.lock(session)?;
        self.write(move |database| {
            // A SQLite worker may continue after its caller is dropped.
            let _lease = lease;
            let transaction = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let key = session.to_string();
            workflows::ensure_deletable(&transaction, &key)?;
            goals::ensure_deletable(&transaction, &key)?;
            transaction.execute("DELETE FROM session_search WHERE session_id = ?1", [&key])?;
            if transaction.execute("DELETE FROM sessions WHERE id = ?1", [&key])? == 0 {
                bail!("session {session} does not exist");
            }
            transaction.commit()?;
            Ok(())
        })
        .await
    }

    async fn read<F, T>(&self, work: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        use_connection(&self.reader, move |connection| {
            let snapshot = connection.transaction()?;
            let result = work(&snapshot)?;
            snapshot.commit()?;
            Ok(result)
        })
        .await
    }

    async fn write<F, T>(&self, work: F) -> Result<T>
    where
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        use_connection(&self.writer, work).await
    }
}

async fn use_connection<F, T>(database: &Arc<Mutex<Connection>>, work: F) -> Result<T>
where
    F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    // Wait in the async queue. Only the operation that owns the connection
    // occupies a blocking worker, and cancelled waiters leave the queue.
    let mut connection = database.clone().lock_owned().await;
    tokio::task::spawn_blocking(move || work(&mut connection))
        .await
        .context("session database worker did not finish")?
}

fn enable_wal(database: &Connection) -> Result<()> {
    let deadline = Instant::now() + BUSY_TIMEOUT;
    loop {
        let select_mode = || {
            let current: String =
                database.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
            if current == "wal" {
                return Ok(current);
            }
            database.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        };
        match select_mode() {
            Ok(mode) if mode == "wal" => return Ok(()),
            Ok(_) => bail!("session database requires SQLite WAL support on this filesystem"),
            // Simultaneous first opens can race the exclusive journal-mode change.
            Err(error)
                if error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error).context("enable the session database WAL"),
        }
    }
}

fn session_exists(database: &Connection, session: Uuid) -> Result<bool> {
    Ok(database.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)",
        [session.to_string()],
        |row| row.get(0),
    )?)
}

fn display_title(text: &str) -> String {
    text.lines().next().unwrap_or("Conversation").to_owned()
}

pub(crate) fn private_directory(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .with_context(|| format!("create {}", path.display()))?;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        bail!(
            "{} must be a directory and cannot be a symlink",
            path.display()
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            bail!(
                "{} must be private to the current user (permissions 0700)",
                path.display()
            );
        }
    }
    Ok(())
}

pub(crate) fn private_file(path: &Path) -> Result<File> {
    open_private_file(path, true)
}

fn open_private_file(path: &Path, create: bool) -> Result<File> {
    let mut options = OpenOptions::new();
    options.create(create).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let file = options
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        bail!("{} must be a regular file", path.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            bail!(
                "{} must be private to the current user (permissions 0600)",
                path.display()
            );
        }
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use std::sync::{Barrier, mpsc};

    use alsvith_core::{Event, EventBody, Journal};
    use anyhow::ensure;
    use tempfile::tempdir;
    use tokio::sync::oneshot;

    use super::{events::read_events, *};

    #[test]
    fn simultaneous_first_opens_initialize_one_database() -> Result<()> {
        let directory = tempdir()?;
        let path = directory.path().join("state");
        let ready = Barrier::new(8);
        thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        ready.wait();
                        Store::open(&path)
                    })
                })
                .collect();
            for worker in workers {
                worker.join().expect("store initialization panicked")?;
            }
            Ok(())
        })
    }

    #[tokio::test]
    async fn a_read_snapshot_leaves_the_journal_writer_available() -> Result<()> {
        let directory = tempdir()?;
        let store = Store::open(&directory.path().join("state"))?;
        let session = Uuid::new_v4();
        let owner = store.acquire_session(session)?;
        owner
            .open(false, "scope".into(), "fixture".into(), None)
            .await?;

        let (begun, snapshot_ready) = oneshot::channel();
        let (release, wait) = mpsc::channel();
        let reader = tokio::spawn({
            let store = store.clone();
            async move {
                store
                    .read(move |database| {
                        ensure!(read_events(database, session)?.is_empty());
                        let _ = begun.send(());
                        wait.recv_timeout(Duration::from_secs(5))?;
                        // The old read transaction sees a consistent view after the new write.
                        ensure!(read_events(database, session)?.is_empty());
                        Ok(())
                    })
                    .await
            }
        });
        snapshot_ready.await?;
        let append = tokio::time::timeout(
            Duration::from_secs(2),
            owner.append(&Event {
                session_id: session,
                run_id: Uuid::new_v4(),
                sequence: None,
                body: EventBody::UserMessage {
                    text: "Committed while reading".into(),
                    images: Vec::new(),
                },
            }),
        )
        .await;
        release.send(())?;
        assert_eq!(append??, 1);
        reader.await??;
        assert_eq!(store.events(session).await?.len(), 1);
        assert_eq!(store.search("committed").await?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn reopen_current_database_during_another_writers_transaction() -> Result<()> {
        let directory = tempdir()?;
        let path = directory.path().join("state");
        let _initial = Store::open(&path)?;
        let mut external = Connection::open(path.join("sessions.sqlite3"))?;
        let transaction = external.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute(
            "INSERT INTO sessions (id, scope, model) VALUES (?1, 'scope', 'fixture')",
            [Uuid::new_v4().to_string()],
        )?;

        let observer = Store::open(&path)?;
        assert!(observer.sessions(1).await?.is_empty());
        transaction.commit()?;
        assert_eq!(observer.sessions(1).await?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_cancelled_delete_keeps_its_lease_until_the_sqlite_worker_finishes() -> Result<()> {
        let directory = tempdir()?;
        let path = directory.path().join("state");
        let store = Store::open(&path)?;
        let session = Uuid::new_v4();
        store
            .acquire_session(session)?
            .open(false, "scope".into(), "fixture".into(), None)
            .await?;
        let mut external = Connection::open(path.join("sessions.sqlite3"))?;
        let transaction = external.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let pending = tokio::spawn({
            let store = store.clone();
            async move { store.delete(session).await }
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while store.writer.try_lock().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await?;

        pending.abort();
        assert!(pending.await.unwrap_err().is_cancelled());
        let remains_locked = store.try_lock_session(session)?.is_none();
        transaction.rollback()?;
        store.write(|_| Ok(())).await?;
        assert!(remains_locked);
        assert!(store.sessions(1).await?.is_empty());
        assert!(store.try_lock_session(session)?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn a_session_owner_keeps_the_lease_while_its_event_commits() -> Result<()> {
        let directory = tempdir()?;
        let path = directory.path().join("state");
        let store = Store::open(&path)?;
        let session = Uuid::new_v4();
        let other_session = Uuid::new_v4();
        store
            .acquire_session(other_session)?
            .open(false, "scope".into(), "fixture".into(), None)
            .await?;
        let owner = store.acquire_session(session)?;
        owner
            .open(false, "scope".into(), "fixture".into(), None)
            .await?;
        let mut event = Event {
            session_id: other_session,
            run_id: Uuid::new_v4(),
            sequence: None,
            body: EventBody::UserMessage {
                text: "One durable event".into(),
                images: Vec::new(),
            },
        };
        assert!(
            owner
                .append(&event)
                .await
                .unwrap_err()
                .to_string()
                .contains("another session")
        );
        assert!(store.events(other_session).await?.is_empty());
        event.session_id = session;
        drop(owner);

        let mut external = Connection::open(path.join("sessions.sqlite3"))?;
        let transaction = external.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let pending = tokio::spawn({
            let store = store.clone();
            async move { store.acquire_session(session)?.append(&event).await }
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while store.writer.try_lock().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await?;

        pending.abort();
        assert!(pending.await.unwrap_err().is_cancelled());
        let remains_locked = store.try_lock_session(session)?.is_none();
        transaction.rollback()?;
        store.write(|_| Ok(())).await?;
        assert!(remains_locked);
        assert_eq!(store.events(session).await?.len(), 1);
        assert!(store.acquire_session(session).is_ok());
        Ok(())
    }

    #[test]
    fn a_different_layout_is_rejected_without_rewriting_its_records() -> Result<()> {
        let directory = tempdir()?;
        let path = directory.path().join("state");
        private_directory(&path)?;
        let database_path = path.join("sessions.sqlite3");
        private_file(&database_path)?;
        let database = Connection::open(&database_path)?;
        database.execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, note TEXT);
             INSERT INTO sessions VALUES ('fixture', 'saved note');",
        )?;
        drop(database);
        let error = Store::open(&path)
            .err()
            .context("expected an incompatible store")?;
        assert!(error.to_string().contains("different storage layout"));
        let database = Connection::open(&database_path)?;
        let note: String = database.query_row("SELECT note FROM sessions", [], |row| row.get(0))?;
        assert_eq!(note, "saved note");
        let tables: i64 = database.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type = 'table'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(tables, 1);
        Ok(())
    }
}
