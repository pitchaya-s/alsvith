use std::sync::Arc;

use alsvith_local::config::{ExtensionEdit, ExtensionSection};

use super::{Controller, EditorTarget, McpUpdate, Page, Preset, TerminalAction};
use crate::safe_text;

impl Controller {
    pub(super) fn edit_extensions(&mut self, section: ExtensionSection) {
        let ready = match section {
            ExtensionSection::Mcp => self.preset_idle(Preset::Mcp(McpUpdate::Definitions)),
            ExtensionSection::Skills => self.settings_ready(),
        };
        if !ready {
            return;
        }
        let engine = &self.session().engine;
        let text = match engine.extensions().as_lua(section) {
            Ok(text) => text,
            Err(error) => {
                self.set_notice(safe_text(&format!(
                    "Cannot open session settings · {error:#}"
                )));
                return;
            }
        };
        let command = engine.config.settings.ui.editor.clone();
        self.dismiss();
        self.terminal_action = Some(TerminalAction::Edit {
            text,
            command,
            target: EditorTarget::Extensions(section),
        });
    }

    pub(super) fn finish_extension_edit(&mut self, section: ExtensionSection, text: &str) {
        let settings = match ExtensionEdit::parse(section, text) {
            Ok(settings) => settings,
            Err(error) => {
                self.set_notice("Edit rejected".into());
                self.set_page(Some(Page::Detail {
                    title: "Session settings rejected".into(),
                    body: safe_text(&format!("{error:#}")),
                    scroll: 0,
                    diff: false,
                }));
                return;
            }
        };
        match settings {
            ExtensionEdit::Skills(skills) => {
                let view = self.session_mut();
                if skills == view.engine.extensions().skills {
                    return;
                }
                Arc::make_mut(&mut view.engine).replace_skill_settings(skills.clone());
                view.options.session_extensions.skills = Some(skills);
                view.notice = "Session skill settings updated".into();
            }
            ExtensionEdit::Mcp(servers) => {
                let view = self.session();
                if servers == view.engine.extensions().mcp {
                    return;
                }
                let mut options = view.options.clone();
                options.session_extensions.mcp = Some(servers);
                self.load_preset(Preset::Mcp(McpUpdate::Definitions), options);
            }
        }
    }
}
