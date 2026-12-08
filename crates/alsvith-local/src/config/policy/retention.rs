use serde::{Deserialize, Serialize};

use alsvith_core::Effect;

/// Maximum lifetimes for operator-approved reuse of a prepared action.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApprovalRetention {
    pub workspace_read: u32,
    pub workspace_edit: u32,
}

impl Default for ApprovalRetention {
    fn default() -> Self {
        Self {
            workspace_read: 3600,
            workspace_edit: 3600,
        }
    }
}

impl ApprovalRetention {
    pub(super) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn seconds(self, effect: Effect) -> Option<u32> {
        let seconds = match effect {
            Effect::WorkspaceRead => self.workspace_read,
            Effect::WorkspaceEdit => self.workspace_edit,
            _ => 0,
        };
        (seconds > 0).then_some(seconds)
    }

    pub(super) fn restricted_by(self, other: Self) -> Self {
        Self {
            workspace_read: self.workspace_read.min(other.workspace_read),
            workspace_edit: self.workspace_edit.min(other.workspace_edit),
        }
    }
}
