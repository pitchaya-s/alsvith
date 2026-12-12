use alsvith_local::{
    config::{ListScope, PickerPlacement, PickerSort},
    engine::WorkspaceSelection,
    store::WorkspaceFilter,
};
use std::{env, path::PathBuf};

use super::{Controller, Page};
use crate::tui::picker::{Choice, Kind, Selection};

impl Controller {
    pub(super) fn workspace_filter(&self, scope: ListScope) -> WorkspaceFilter {
        if scope == ListScope::Global {
            WorkspaceFilter::Global
        } else {
            WorkspaceFilter::Workspace(self.session().engine.workspace.clone())
        }
    }

    pub(super) fn workspace_picker(
        &mut self,
        argument: &str,
        sort_by: Option<PickerSort>,
        placement: Option<PickerPlacement>,
    ) {
        let query = if argument.is_empty() {
            self.session()
                .engine
                .workspace
                .clone()
                .or_else(|| {
                    env::current_dir()
                        .ok()
                        .map(|path| path.display().to_string())
                })
                .unwrap_or_default()
        } else {
            argument.into()
        };
        self.open_picker(Kind::Workspaces, query, None, sort_by, placement);
    }

    pub(super) fn workspace_choices(&self, input: &str) -> Vec<Choice> {
        let engine = &self.session().engine;
        let mut choices = Vec::new();
        if !input.trim().is_empty() {
            let path = PathBuf::from(input.trim());
            let local = engine.model.is_local();
            choices.push(Choice {
                primary: if local {
                    "Use folder with local model"
                } else {
                    "Use folder with explicit attachments"
                }
                .into(),
                detail: if local {
                    "Workspace tools use the configured local connection"
                } else {
                    "Select files yourself for the model"
                }
                .into(),
                select: Selection::Workspace {
                    path: Some(path.clone()),
                    share: false,
                },
            });
            if !local {
                choices.push(Choice {
                    primary: format!("Share with {}", engine.model.model_name()),
                    detail: format!(
                        "{} can receive eligible workspace content",
                        engine.provider_id
                    ),
                    select: Selection::Workspace {
                        path: Some(path),
                        share: true,
                    },
                });
            }
        }
        choices.push(Choice {
            primary: "Personal mode".into(),
            detail: "Start a conversation without a workspace".into(),
            select: Selection::Workspace {
                path: None,
                share: false,
            },
        });
        choices
    }

    pub(super) fn refresh_workspace_picker(&mut self) {
        let Some(Page::Pick(picker)) = &self.page else {
            return;
        };
        let choices = self.workspace_choices(picker.query.text());
        if let Some(Page::Pick(picker)) = &mut self.page {
            picker.choices = choices;
        }
    }

    pub(super) fn select_workspace(&mut self, path: Option<PathBuf>, share: bool) {
        let view = self.session();
        let mut options = view.options.clone();
        options.provider = Some(view.engine.provider_id.clone());
        options.model = Some(view.engine.model.model_name().to_owned());
        options.workspace = WorkspaceSelection::selected(path);
        options.share_workspace = Some(share);
        options.trust_project = false;
        self.switch(options);
    }
}
