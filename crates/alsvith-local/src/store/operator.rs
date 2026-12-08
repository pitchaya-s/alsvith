use std::{
    fs::{self, File, TryLockError},
    io,
    path::PathBuf,
};

use alsvith_core::Event;
use anyhow::{Context, Result, bail};
use rusqlite::Connection;
use uuid::Uuid;

use crate::store::{Store, open_private_file, private_file};

#[derive(Clone, Copy)]
pub(super) enum Interaction {
    Review,
    Question,
}

pub(super) struct InteractionLease {
    path: PathBuf,
    lock: Option<File>,
}

impl Drop for InteractionLease {
    fn drop(&mut self) {
        drop(self.lock.take());
        let _ = fs::remove_file(&self.path);
    }
}

impl Store {
    pub(super) fn own_interaction(
        &self,
        interaction: Interaction,
        id: Uuid,
    ) -> Result<InteractionLease> {
        let path = self.interaction_lock_path(interaction, id);
        let file = private_file(&path)?;
        match file.try_lock() {
            Ok(()) => Ok(InteractionLease {
                path,
                lock: Some(file),
            }),
            Err(TryLockError::WouldBlock) => {
                bail!("interaction {id} already has an execution owner")
            }
            Err(TryLockError::Error(error)) => Err(error).context("lock interaction"),
        }
    }

    pub(super) fn interaction_has_owner(&self, interaction: Interaction, id: Uuid) -> Result<bool> {
        let path = self.interaction_lock_path(interaction, id);
        let file = match open_private_file(&path, false) {
            Ok(file) => file,
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|cause| cause.kind() == io::ErrorKind::NotFound) =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        match file.try_lock() {
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(error)) => Err(error).context("check interaction owner"),
            Ok(()) => {
                // Interaction IDs belong to one live proposal each.
                drop(InteractionLease {
                    path,
                    lock: Some(file),
                });
                Ok(false)
            }
        }
    }

    /// Remove the lock file of a discarded interaction unless a process still holds it.
    ///
    /// A holder removes the file when it stops, and an unremoved file only costs an empty
    /// entry under `locks`, so a failure here does not undo the discard.
    pub(super) fn release_interaction(&self, interaction: Interaction, id: Uuid) {
        let _ = self.interaction_has_owner(interaction, id);
    }

    fn interaction_lock_path(&self, interaction: Interaction, id: Uuid) -> PathBuf {
        let prefix = match interaction {
            Interaction::Review => "review",
            Interaction::Question => "question",
        };
        self.directory()
            .join("locks")
            .join(format!("{prefix}-{id}"))
    }
}

pub(super) fn current_event(db: &Connection, session: Uuid) -> Result<(String, i64, Event)> {
    use rusqlite::OptionalExtension;

    let (request, sequence, body): (String, i64, String) = db
        .query_row(
            "SELECT q.request_id, e.seq, e.body FROM turn_queue q
         JOIN events e ON e.session_id = q.session_id AND e.seq >= q.first_sequence
         WHERE q.session_id = ?1 AND q.status = 'running' AND q.cancel_requested = 0
         ORDER BY e.seq DESC LIMIT 1",
            [session.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .context("there is no active execution for the operator request")?;
    Ok((request, sequence, serde_json::from_str(&body)?))
}
