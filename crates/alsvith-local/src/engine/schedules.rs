use std::path::PathBuf;

use alsvith_core::{Rule, Tools};
use anyhow::{Context, Result, ensure};

use crate::{
    config::schedule::Trigger,
    store::schedules::{Binding, FileSnapshot, SavedSchedule},
};

use super::{Engine, Options};

impl Engine {
    pub async fn install_schedule(
        &self,
        options: &Options,
        name: String,
        paused: bool,
        replace: bool,
    ) -> Result<SavedSchedule> {
        self.toolbox.validate_scope().await?;
        let definition = self
            .config
            .settings
            .schedules
            .get(&name)
            .with_context(|| format!("no configured schedule {name:?}"))?
            .clone();
        let plan = definition.plan(&self.config.settings.workflows)?;
        let binding = Binding {
            target: self.goal_environment()?,
            workflow: self.prepare_workflow(options, plan).await?,
        };
        let baseline = match &definition.trigger {
            Trigger::FileChange(file) => Some(self.observe_schedule_file(file.path.clone()).await),
            _ => None,
        };
        self.store
            .install_schedule(name, definition, binding, baseline, paused, replace)
            .await
    }

    pub(crate) async fn observe_schedule_file(&self, path: PathBuf) -> Result<FileSnapshot> {
        self.toolbox.validate_scope().await?;
        let workspace = self
            .toolbox
            .workspace()
            .cloned()
            .context("file monitoring needs a selected workspace")?;
        ensure!(
            self.toolbox.policy().workspace_read == Rule::Allow,
            "file monitoring needs an allow policy for workspace reads"
        );
        tokio::task::spawn_blocking(move || {
            let version = workspace
                .read_version_if_present(&path)
                .with_context(|| format!("monitor workspace file {}", path.display()))?;
            Ok(FileSnapshot {
                sha256: version.map(|file| file.sha256),
            })
        })
        .await?
    }

    pub(crate) async fn schedule_scope_error(&self) -> Option<String> {
        self.toolbox
            .validate_scope()
            .await
            .err()
            .map(|error| format!("{error:#}"))
    }
}
