//! The `folder` argument of the read tools, which reads an added folder instead of the
//! workspace.

use alsvith_core::{Action, ActionContext, ActionResult, ApprovalSubject, Call, Plan, ToolSpec};
use anyhow::{Result, bail};
use async_trait::async_trait;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::filesystem::OUTLINE_TOOL;
use crate::workspace::folders::Folder;

pub(super) const FOLDER_ARGUMENT: &str = "folder";

/// The tools that take the `folder` argument. Added folders are read-only.
const FOLDER_TOOLS: [&str; 4] = ["files_read", "files_list", "files_search", OUTLINE_TOOL];

/// Offer the added folders by name to a tool that can read them.
pub(super) fn add_argument(mut specification: ToolSpec, folders: &[Folder]) -> ToolSpec {
    if folders.is_empty() || !FOLDER_TOOLS.contains(&specification.name.as_str()) {
        return specification;
    }
    let names: Vec<_> = folders.iter().map(|folder| folder.name.as_str()).collect();
    if let Some(properties) = specification
        .schema
        .get_mut("properties")
        .and_then(Value::as_object_mut)
    {
        properties.insert(
            FOLDER_ARGUMENT.into(),
            json!({
                "type": "string",
                "enum": names,
                "description": "read this added folder instead of the workspace. Paths are relative to the folder",
            }),
        );
    }
    specification
}

/// The added folder a call names, with the call that reads it. A call without the argument
/// reads the workspace.
pub(super) fn split<'a>(call: &Call, folders: &'a [Folder]) -> Result<Option<(Call, &'a Folder)>> {
    let Some(name) = call.arguments.get(FOLDER_ARGUMENT) else {
        return Ok(None);
    };
    if !FOLDER_TOOLS.contains(&call.name.as_str()) {
        bail!(
            "added folders are read-only, and {} works only in the workspace",
            call.name
        );
    }
    let name = name.as_str().unwrap_or_default();
    let Some(folder) = folders.iter().find(|folder| folder.name == name) else {
        let names: Vec<_> = folders.iter().map(|folder| folder.name.as_str()).collect();
        bail!(
            "no added folder is named {name:?}. The added folders are {}",
            if names.is_empty() {
                "none".into()
            } else {
                names.join(", ")
            }
        );
    };
    let mut call = call.clone();
    if let Some(arguments) = call.arguments.as_object_mut() {
        arguments.remove(FOLDER_ARGUMENT);
    }
    Ok(Some((call, folder)))
}

/// A read of an added folder. Its target names the folder, and its approvals are its own.
pub(super) struct InFolder {
    action: Box<dyn Action>,
    plan: Plan,
    folder: Folder,
}

impl InFolder {
    pub(super) fn new(action: Box<dyn Action>, folder: Folder) -> Self {
        let mut plan = action.plan().clone();
        plan.target = format!("{}:{}", folder.name, plan.target);
        Self {
            action,
            plan,
            folder,
        }
    }
}

#[async_trait]
impl Action for InFolder {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    fn approval_subject(&self) -> Option<ApprovalSubject> {
        let subject = self.action.approval_subject()?;
        let mut digest = Sha256::new();
        serde_json::to_writer(
            &mut digest,
            &(
                "added folder",
                self.folder.workspace.root(),
                subject.fingerprint,
            ),
        )
        .ok()?;
        Some(ApprovalSubject {
            fingerprint: format!("{:x}", digest.finalize()),
            summary: format!(
                "{} in the added folder {}",
                subject.summary, self.folder.name
            ),
        })
    }

    fn recovery_hint(&self) -> Option<String> {
        self.action.recovery_hint()
    }

    async fn execute(self: Box<Self>, context: ActionContext) -> ActionResult {
        self.action.execute(context).await
    }
}
