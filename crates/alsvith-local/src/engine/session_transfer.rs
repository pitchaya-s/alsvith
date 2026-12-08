use std::sync::Arc;

use alsvith_core::{Model, Tools};
use anyhow::Result;

use crate::{
    config::LoadedConfig,
    session::{ImportedSession, SessionBundle},
    store::Store,
};

use super::{Engine, Options};

impl Engine {
    pub async fn import_session_into(
        config: Arc<LoadedConfig>,
        store: Store,
        options: &Options,
        ephemeral: Option<String>,
        bundle: SessionBundle,
    ) -> Result<ImportedSession> {
        // Binding a destination only needs the local scope, before integration discovery.
        Self::build(config, store, options, ephemeral, None)
            .await?
            .import_session(bundle)
            .await
    }

    pub async fn import_session(&self, bundle: SessionBundle) -> Result<ImportedSession> {
        self.toolbox.validate_scope().await?;
        self.store
            .import_session_bundle(
                bundle,
                self.scope.clone(),
                self.model.label().to_owned(),
                self.workspace.clone(),
                self.preset.clone(),
            )
            .await
    }
}
