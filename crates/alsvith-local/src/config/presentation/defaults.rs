use std::{collections::BTreeMap, sync::OnceLock};

use serde::Deserialize;

use crate::config::lua;

use super::{
    CommandSuggestions, Component, ComposerPresentation, Labels, Markdown, Presentation, Reasoning,
    Slot, StatusComponents, Template, TodoRows, ToolRenderer, UserMessage, Welcome,
};

pub const DEFAULT_PRESENTATION_LUA: &str = include_str!("../../../defaults/presentation.lua");

impl Default for Presentation {
    fn default() -> Self {
        #[derive(Deserialize)]
        struct Defaults {
            ui: UiDefaults,
        }

        #[derive(Deserialize)]
        struct UiDefaults {
            presentation: BuiltinPresentation,
        }

        // Read the complete shipped declaration without entering the user override path.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct BuiltinPresentation {
            density: super::Density,
            edge_padding: u16,
            tool_preview: u16,
            edit_preview: u16,
            collapsed_marker: String,
            expanded_marker: String,
            inspector: Vec<String>,
            slots: Vec<Slot>,
            header: Vec<String>,
            status: StatusComponents,
            components: BTreeMap<String, Component>,
            tool_title: Template,
            labels: Labels,
            markdown: Markdown,
            welcome: Welcome,
            composer: ComposerPresentation,
            reasoning: Reasoning,
            todo: TodoRows,
            user_message: UserMessage,
            renderers: BTreeMap<String, ToolRenderer>,
            command_suggestions: CommandSuggestions,
        }

        static DEFAULT: OnceLock<Presentation> = OnceLock::new();
        DEFAULT
            .get_or_init(|| {
                let defaults: Defaults =
                    lua::read(DEFAULT_PRESENTATION_LUA, "bundled presentation")
                        .expect("embedded presentation declaration parses");
                let BuiltinPresentation {
                    density,
                    edge_padding,
                    tool_preview,
                    edit_preview,
                    collapsed_marker,
                    expanded_marker,
                    inspector,
                    slots,
                    header,
                    status,
                    components,
                    tool_title,
                    labels,
                    markdown,
                    welcome,
                    composer,
                    reasoning,
                    todo,
                    user_message,
                    renderers,
                    command_suggestions,
                } = defaults.ui.presentation;
                let presentation = Self {
                    density,
                    edge_padding,
                    tool_preview,
                    edit_preview,
                    collapsed_marker,
                    expanded_marker,
                    inspector,
                    slots,
                    header,
                    status,
                    components,
                    tool_title,
                    labels,
                    markdown,
                    welcome,
                    composer,
                    reasoning,
                    todo,
                    user_message,
                    renderers,
                    command_suggestions,
                    clipboard_toast: Default::default(),
                };
                presentation
                    .validate()
                    .expect("embedded presentation declaration is valid");
                presentation
            })
            .clone()
    }
}
