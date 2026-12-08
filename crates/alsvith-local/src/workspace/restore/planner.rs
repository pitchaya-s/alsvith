use std::path::{Path, PathBuf};

use alsvith_core::Rule;
use anyhow::{Context, Result, ensure};
use uuid::Uuid;

use crate::{
    config::{EditHistory, LoadedConfig},
    engine::{Options, WorkspaceSelection},
    store::{
        ConversationPreview, EditState, SessionOwner, Store,
        edits::{EditSnapshot, RedoSnapshot, Rewind, RewindSnapshot},
    },
};

use super::{
    EditBatch, EditRestore, RestoreOperation, RestorePreview, RestoreTarget, Workspace,
    confirmation, inspect, rewind,
};
use crate::workspace::configure_workspace;

enum Sources {
    Single(EditSnapshot),
    Rewind {
        before: i64,
        selection: RewindSnapshot,
    },
    Redo(RedoSnapshot),
}

struct InspectedRestore {
    batch: EditBatch,
    operation: RestoreOperation,
    recovery_files: Vec<PathBuf>,
    conversation: Option<ConversationPreview>,
}

impl Sources {
    async fn select(owner: &SessionOwner<'_>, target: RestoreTarget) -> Result<Self> {
        Ok(match target {
            RestoreTarget::Edit { edit } => {
                let snapshot = owner.edit_snapshot(edit).await?;
                ensure!(
                    snapshot.entry.state != EditState::Restored,
                    "saved edit {edit} was already restored"
                );
                Self::Single(snapshot)
            }
            RestoreTarget::Before {
                before,
                conversation,
            } => Self::Rewind {
                before,
                selection: owner.rewind_snapshot(before, conversation).await?,
            },
            RestoreTarget::Redo { redo } => Self::Redo(owner.redo_snapshot(redo).await?),
        })
    }

    fn workspace(&self) -> Result<(&Path, &str)> {
        let edit = match self {
            Self::Single(snapshot) => snapshot,
            Self::Rewind { selection, .. } => selection.edits.first().context("no saved edits")?,
            Self::Redo(snapshot) => return Ok((&snapshot.workspace, &snapshot.root_identity)),
        };
        Ok((&edit.entry.workspace, &edit.root_identity))
    }

    fn inspect(
        self,
        workspace: &Workspace,
        identity: &str,
        limits: EditHistory,
    ) -> Result<InspectedRestore> {
        let (batch, revision, conversation) = match self {
            Self::Single(snapshot) => {
                let id = snapshot.entry.id;
                let (batch, recovery_files) = inspect(workspace, snapshot)?;
                return Ok(InspectedRestore {
                    batch,
                    operation: RestoreOperation::Edit(id),
                    recovery_files,
                    conversation: None,
                });
            }
            Self::Rewind { before, selection } => {
                let edit_ids = selection.edits.iter().map(|edit| edit.entry.id).collect();
                let (batch, recovery_files) = rewind::inspect(
                    workspace,
                    identity,
                    selection.edits,
                    selection.pending.as_ref(),
                )?;
                (
                    batch,
                    Rewind {
                        before,
                        edit_ids,
                        pending: selection.pending,
                        recovery_files,
                        redo: None,
                        limits,
                        conversation: selection
                            .conversation
                            .as_ref()
                            .map(ConversationPreview::selection),
                    },
                    selection.conversation,
                )
            }
            Self::Redo(snapshot) => {
                let (batch, recovery_files) = rewind::inspect_files(
                    workspace,
                    snapshot.files,
                    snapshot.pending.as_ref(),
                    "the rewind",
                )?;
                (
                    batch,
                    Rewind {
                        before: snapshot.before,
                        edit_ids: snapshot.edit_ids,
                        pending: snapshot.pending,
                        recovery_files,
                        redo: Some(snapshot.id),
                        limits,
                        conversation: snapshot
                            .conversation
                            .as_ref()
                            .map(ConversationPreview::selection),
                    },
                    snapshot.conversation,
                )
            }
        };
        let recovery_files = revision.recovery_files.clone();
        Ok(InspectedRestore {
            batch,
            operation: RestoreOperation::Revision(Box::new(revision)),
            recovery_files,
            conversation,
        })
    }
}

pub async fn prepare_restore<'a>(
    store: &'a Store,
    config: &LoadedConfig,
    options: &Options,
    session: Uuid,
    target: RestoreTarget,
) -> Result<EditRestore<'a>> {
    let owner = store.acquire_session(session)?;
    let sources = Sources::select(&owner, target).await?;
    let (root, identity) = sources.workspace()?;
    let (root, identity) = (root.to_owned(), identity.to_owned());
    if !matches!(options.workspace, WorkspaceSelection::Configured) {
        ensure!(
            options
                .workspace
                .resolve(&config.settings.workspace)?
                .as_deref()
                == Some(root.as_path()),
            "the saved edit belongs to workspace {}",
            root.display(),
        );
    }
    let preset = store.session_preset(session).await?;
    let policy = crate::workspace::operator_policy(config, options, preset.as_ref())?;
    ensure!(
        policy.workspace_edit != Rule::Deny && policy.workspace_read != Rule::Deny,
        "the current policy withholds workspace restore access"
    );
    let limits = config.settings.workspace.edit_history;
    let scope = config.scope.clone();
    let excludes = config.settings.workspace.exclude.clone();
    let trust_project = options.trust_project;
    let (workspace, batch, preview, scope, operation) = tokio::task::spawn_blocking(move || {
        scope.validate()?;
        let (mut workspace, _, _) = configure_workspace(&root, &excludes, trust_project)?;
        workspace.set_permissions(&policy.workspace_paths)?;
        ensure!(
            workspace.edit_supported(),
            "restore is unavailable on this platform"
        );
        ensure!(
            workspace.identity()? == identity,
            "the saved workspace directory has changed"
        );
        let InspectedRestore {
            batch,
            operation,
            recovery_files,
            conversation,
        } = sources.inspect(&workspace, &identity, limits)?;
        let (target, edits, pending) = match &operation {
            RestoreOperation::Edit(edit) => (RestoreTarget::Edit { edit: *edit }, Vec::new(), None),
            RestoreOperation::Revision(revision) => {
                let target = if revision.redo.is_some() {
                    RestoreTarget::Redo {
                        redo: revision.redo,
                    }
                } else {
                    RestoreTarget::Before {
                        before: revision.before,
                        conversation: conversation.is_some(),
                    }
                };
                (target, revision.edit_ids.clone(), revision.pending.as_ref())
            }
        };
        let (_, mut diff) = batch.preview()?;
        if matches!(target, RestoreTarget::Redo { .. }) && batch.change_count() == 0 {
            diff = "All paths match their pre-rewind versions.".into();
        }
        let mut preview = RestorePreview {
            session,
            target,
            edits,
            pending: pending.map(|revision| revision.id),
            workspace: workspace.root().to_owned(),
            changes: batch.change_count(),
            unchanged: batch
                .changes
                .iter()
                .filter(|file| !file.is_change())
                .map(|file| file.path.clone())
                .collect(),
            recovery_files,
            conversation,
            diff,
            confirmation: String::new(),
        };
        preview.confirmation = confirmation(&preview, pending, &identity, &batch)?;
        Ok::<_, anyhow::Error>((workspace, batch, preview, scope, operation))
    })
    .await
    .context("restore planner stopped")??;
    Ok(EditRestore {
        owner,
        workspace,
        scope,
        batch,
        operation,
        preview,
    })
}
