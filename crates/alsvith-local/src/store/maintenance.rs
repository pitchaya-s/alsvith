//! Integrity checks, snapshots and restores of the whole session database.

use std::{
    fs::{self, File, TryLockError},
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OpenFlags, backup::Backup};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{BUSY_TIMEOUT, Store, schema};

const DATABASE: &str = "sessions.sqlite3";
const MAX_PROBLEMS: usize = 100;
const RESTORE_PAGES: i32 = 1024;

/// The condition of a session database, read without changing it.
#[derive(Debug, Serialize)]
pub struct StoreReport {
    pub database: PathBuf,
    pub bytes: u64,
    pub reclaimable_bytes: u64,
    pub write_ahead_log_bytes: u64,
    pub sessions: u64,
    pub events: u64,
    pub problems: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct StoreBackup {
    pub path: PathBuf,
    pub bytes: u64,
    pub sessions: u64,
    pub sha256: String,
}

#[derive(Debug, Serialize)]
pub struct StoreRestore {
    pub sessions: u64,
    /// A snapshot of the replaced database, saved before the restore.
    pub previous: PathBuf,
    pub previous_sessions: u64,
}

impl Store {
    /// Check the database in `directory` without creating or migrating it.
    pub fn inspect(directory: &Path, quick: bool) -> Result<StoreReport> {
        let database = directory.join(DATABASE);
        ensure!(
            database.is_file(),
            "{} has no session database",
            directory.display()
        );
        let connection = read_only(&database)?;
        Ok(report(&connection, database, quick))
    }

    /// Check a backup file before it replaces anything.
    pub fn inspect_backup(source: &Path) -> Result<StoreReport> {
        Ok(report(&open_backup(source)?, source.to_path_buf(), false))
    }

    /// Write a consistent snapshot to a new private file while other clients keep working.
    pub async fn backup(&self, target: &Path) -> Result<StoreBackup> {
        let target = target.to_path_buf();
        self.write(move |database| snapshot(database, &target))
            .await
    }

    /// Replace the database in `directory` with a verified backup.
    ///
    /// The previous contents are saved beside the database first, so a restore can be undone
    /// by restoring that file.
    pub async fn restore(directory: &Path, source: &Path) -> Result<StoreRestore> {
        let (directory, source) = (directory.to_path_buf(), source.to_path_buf());
        tokio::task::spawn_blocking(move || restore(&directory, &source))
            .await
            .context("store restore worker did not finish")?
    }

    /// Take the supervisor lease and confirm that no session is running.
    ///
    /// Session leases are released again at once. Holding one descriptor per saved session
    /// would exhaust the process limit in a large store.
    fn ensure_idle(&self) -> Result<File> {
        let supervisor = self.acquire_background_supervisor()?;
        for entry in fs::read_dir(self.directory.join("locks"))? {
            let entry = entry?;
            let lease = super::open_private_file(&entry.path(), false)?;
            match lease.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => bail!(
                    "session {} is active. Close other Alsvith processes before restoring",
                    entry.file_name().to_string_lossy()
                ),
                Err(TryLockError::Error(error)) => {
                    return Err(error).context("inspect session lease");
                }
            }
        }
        Ok(supervisor)
    }
}

fn restore(directory: &Path, source: &Path) -> Result<StoreRestore> {
    let incoming = open_backup(source)?;
    let problems = examine(&incoming, false);
    ensure!(
        problems.is_empty(),
        "the backup failed verification: {}",
        problems.join("; ")
    );
    let store = Store::open(directory)?;
    let database = directory.join(DATABASE);
    ensure!(
        source.canonicalize()? != database.canonicalize()?,
        "choose a backup file, not the active database"
    );
    let _idle = store.ensure_idle()?;
    let mut live = Connection::open(&database)?;
    live.busy_timeout(BUSY_TIMEOUT)?;
    live.pragma_update(None, "synchronous", "FULL")?;
    let stamp: String = live.query_row("SELECT strftime('%Y%m%dT%H%M%SZ', 'now')", [], |row| {
        row.get(0)
    })?;
    // Restores within one second, such as an immediate undo, get distinct names.
    let previous = (1..)
        .map(|attempt| match attempt {
            1 => format!("sessions.before-restore-{stamp}.sqlite3"),
            _ => format!("sessions.before-restore-{stamp}-{attempt}.sqlite3"),
        })
        .map(|name| directory.join(name))
        .find(|path| !path.exists())
        .context("name the saved copy of the current database")?;
    let saved = snapshot(&live, &previous)?;
    drop(store);
    Backup::new(&incoming, &mut live)
        .and_then(|backup| backup.run_to_completion(RESTORE_PAGES, Duration::ZERO, None))
        .with_context(|| {
            format!(
                "restore the backup. The previous database is saved at {}",
                previous.display()
            )
        })?;
    // Move the restored pages out of the write-ahead log and into the database file.
    live.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    drop(live);
    // Opening the store installs tables added after the backup was taken.
    Store::open(directory)?;
    let restored = read_only(&database)?;
    Ok(StoreRestore {
        sessions: count(&restored, "sessions"),
        previous,
        previous_sessions: saved.sessions,
    })
}

fn snapshot(database: &Connection, target: &Path) -> Result<StoreBackup> {
    let name = target
        .to_str()
        .context("backup paths must be valid UTF-8")?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(target) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => bail!(
            "{} already exists. A backup never overwrites a file",
            target.display()
        ),
        Err(error) => {
            return Err(error).with_context(|| format!("create backup file {}", target.display()));
        }
    }
    let written = (|| {
        // SQLite fills the empty file from one read snapshot of the live database.
        database
            .execute("VACUUM INTO ?1", [name])
            .context("write the backup")?;
        File::open(target)?.sync_all()?;
        if let Some(parent) = target.parent().filter(|path| !path.as_os_str().is_empty()) {
            File::open(parent)?.sync_all()?;
        }
        let copy = open_backup(target)?;
        let problems = examine(&copy, false);
        ensure!(
            problems.is_empty(),
            "the new backup failed verification: {}",
            problems.join("; ")
        );
        Ok(StoreBackup {
            path: target.to_path_buf(),
            bytes: fs::metadata(target)?.len(),
            sessions: count(&copy, "sessions"),
            sha256: digest(target)?,
        })
    })();
    if written.is_err() {
        let _ = fs::remove_file(target);
    }
    written
}

fn read_only(database: &Path) -> Result<Connection> {
    let connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("open {}", database.display()))?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    Ok(connection)
}

/// Open a backup as a fixed file. A sibling write-ahead log would mean it is a live copy.
fn open_backup(source: &Path) -> Result<Connection> {
    ensure!(
        source.is_file(),
        "{} is not a backup file",
        source.display()
    );
    let mut log = source.as_os_str().to_owned();
    log.push("-wal");
    ensure!(
        fs::metadata(&log).map_or(true, |log| log.len() == 0),
        "{} has an unmerged write-ahead log. Create backups with `alsvth store backup`",
        source.display()
    );
    let path = source.canonicalize()?;
    let path = path.to_str().context("backup paths must be valid UTF-8")?;
    let mut address = String::from("file:");
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
            address.push(byte as char);
        } else {
            address.push_str(&format!("%{byte:02X}"));
        }
    }
    address.push_str("?immutable=1");
    Connection::open_with_flags(
        address,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .with_context(|| format!("open backup {}", source.display()))
}

fn report(connection: &Connection, database: PathBuf, quick: bool) -> StoreReport {
    let pragma = |name: &str| -> u64 {
        connection
            .pragma_query_value(None, name, |row| row.get::<_, i64>(0))
            .map_or(0, |value| value.max(0) as u64)
    };
    let page = pragma("page_size");
    let mut log = database.as_os_str().to_owned();
    log.push("-wal");
    StoreReport {
        bytes: pragma("page_count") * page,
        reclaimable_bytes: pragma("freelist_count") * page,
        write_ahead_log_bytes: fs::metadata(log).map_or(0, |log| log.len()),
        sessions: count(connection, "sessions"),
        events: count(connection, "events"),
        problems: examine(connection, quick),
        database,
    }
}

/// Collect corruption, broken references and layout mismatches as readable findings.
fn examine(connection: &Connection, quick: bool) -> Vec<String> {
    let mut problems = Vec::new();
    let check = if quick {
        "quick_check"
    } else {
        "integrity_check"
    };
    let structure = (|| -> rusqlite::Result<()> {
        let mut statement = connection.prepare(&format!("PRAGMA {check}({MAX_PROBLEMS})"))?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let finding: String = row.get(0)?;
            if finding != "ok" {
                problems.push(finding);
            }
        }
        let mut statement = connection.prepare("PRAGMA foreign_key_check")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            if problems.len() >= MAX_PROBLEMS {
                break;
            }
            let table: String = row.get(0)?;
            let parent: String = row.get(2)?;
            let row = row
                .get::<_, Option<i64>>(1)?
                .map_or_else(|| "a row".into(), |id| format!("row {id}"));
            problems.push(format!("{table} {row} refers to a missing {parent} row"));
        }
        Ok(())
    })();
    if let Err(error) = structure {
        problems.push(format!("the database could not be read: {error}"));
    } else if let Err(error) = schema::validate(connection) {
        problems.push(format!("{error:#}"));
    }
    problems
}

fn count(connection: &Connection, table: &str) -> u64 {
    connection
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get::<_, i64>(0)
        })
        .map_or(0, |rows| rows.max(0) as u64)
}

fn digest(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(format!("{:x}", hash.finalize()));
        }
        hash.update(&buffer[..read]);
    }
}
