use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde_json::Value;

pub(super) const TOOLS_LIST_CHANGED: &str = "notifications/tools/list_changed";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct CatalogEpoch {
    pub(super) changes: u64,
    watch: u64,
}

#[derive(Default)]
pub(super) struct ToolListChanges {
    enabled: AtomicBool,
    generation: AtomicU64,
    watch_generation: AtomicU64,
}

impl ToolListChanges {
    pub(super) fn configure(&self, handshake: &Value, watch: bool) {
        let enabled = watch
            && handshake.pointer("/capabilities/tools/listChanged") == Some(&Value::Bool(true));
        self.enabled.store(enabled, Ordering::Release);
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub(super) fn epoch(&self) -> CatalogEpoch {
        CatalogEpoch {
            changes: self.generation(),
            watch: self.watch_generation.load(Ordering::Acquire),
        }
    }

    pub(super) fn watch_confirmed(&self) {
        // Refresh metadata after a gap without discarding an in-flight listing
        // solely because the new feed acknowledged our subscription.
        self.watch_generation.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn observe(&self, notification: &str) {
        if notification == TOOLS_LIST_CHANGED && self.enabled() {
            self.invalidate();
        }
    }

    pub(super) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
}
