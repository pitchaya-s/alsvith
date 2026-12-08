use std::{
    collections::BTreeMap,
    sync::{Arc, PoisonError, RwLock},
};

use tokio::sync::Mutex;

use super::{notifications::CatalogEpoch, registry::Descriptor};

pub(super) struct ToolCatalog {
    pub(super) epoch: CatalogEpoch,
    pub(super) tools: BTreeMap<String, Arc<Descriptor>>,
}

/// Published snapshots are immutable. A turn keeps the tool contracts it started with.
pub(super) struct LiveCatalog {
    current: RwLock<Arc<ToolCatalog>>,
    pub(super) refresh: Mutex<()>,
}

impl LiveCatalog {
    pub(super) fn new(catalog: Arc<ToolCatalog>) -> Self {
        Self {
            current: RwLock::new(catalog),
            refresh: Mutex::new(()),
        }
    }

    pub(super) fn latest(&self) -> Arc<ToolCatalog> {
        self.current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(super) fn publish(&self, catalog: Arc<ToolCatalog>) {
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = catalog;
    }

    pub(super) fn permits(&self, generation: u64, tool: &Descriptor) -> bool {
        let catalog = self.current.read().unwrap_or_else(PoisonError::into_inner);
        catalog.epoch.changes == generation
            && catalog
                .tools
                .get(&tool.spec.name)
                .is_some_and(|current| current.revision == tool.revision)
    }
}
