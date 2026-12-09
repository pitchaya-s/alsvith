use alsvith_local::tools::ToolBlock;

use super::{Controller, Page, Preset};
use crate::{
    review_text,
    tui::picker::{Choice, Kind, Selection},
};

impl Controller {
    pub(super) fn toggle_tool(&mut self, name: &str) {
        if !self.preset_idle(Preset::Tools) {
            return;
        }
        let Some(blocker) = self
            .session()
            .engine
            .tool_catalog(true)
            .into_iter()
            .find(|tool| tool.specification.name == name)
            .map(|tool| tool.blocked)
        else {
            return;
        };
        let mut options = self.session().options.clone();
        let disabled = &mut options.tool_selection.disabled_tools;
        match blocker {
            None => {
                disabled.insert(name.into());
            }
            Some(ToolBlock::Session) => {
                disabled.remove(name);
            }
            Some(reason) => {
                self.set_notice(format!("{name} · {}", reason.explanation()));
                return;
            }
        }
        self.load_preset(Preset::Tools, options);
    }

    pub(super) fn refresh_tool_picker(&mut self) {
        if !matches!(&self.page, Some(Page::Pick(picker)) if picker.kind == Kind::Tools) {
            return;
        }
        let choices = self.tool_choices();
        if let Some(Page::Pick(picker)) = &mut self.page {
            picker.choices = choices;
            picker.step(0);
        }
    }

    pub(super) fn tool_choices(&self) -> Vec<Choice> {
        self.session()
            .engine
            .tool_catalog(true)
            .into_iter()
            .map(|tool| Choice {
                detail: tool.selection_label().into(),
                select: Selection::Tool(tool.specification.name.clone()),
                primary: tool.specification.name,
            })
            .collect()
    }

    pub(super) fn inspect_tool(&mut self, name: &str) {
        let session = self.session();
        let Some(tool) = session
            .engine
            .tool_catalog(true)
            .into_iter()
            .find(|tool| tool.specification.name == name)
        else {
            self.set_notice("Tool unavailable in this session".into());
            return;
        };
        let scope_action = match tool.blocked {
            Some(ToolBlock::Workspace | ToolBlock::WorkspaceSharing) => {
                "\nUse /workspace to select a folder and sharing."
            }
            Some(ToolBlock::Policy | ToolBlock::ToolList) => {
                "\nUse /profile to select another profile or edit the profile's Lua settings."
            }
            _ => "",
        };
        let schema = serde_json::to_string_pretty(&tool.specification.schema).unwrap_or_default();
        let check = if tool.argument_policy {
            format!("\nCheck a concrete input with alsvth tools check {name} JSON.")
        } else {
            String::new()
        };
        let output = tool
            .output_schema
            .as_deref()
            .and_then(|schema| serde_json::to_string_pretty(schema).ok())
            .map_or_else(String::new, |schema| format!("\n\nOutput schema\n{schema}"));
        self.set_page(Some(Page::Detail {
            title: name.into(),
            body: review_text(&format!(
                "{}\n\n{} · profile {}{scope_action}{check}\n\nInput schema\n{schema}{output}",
                tool.specification.description,
                tool.selection_label(),
                session.engine.profile
            )),
            scroll: 0,
            diff: false,
        }));
    }
}
