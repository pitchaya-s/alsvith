use super::{Controller, Modal, Page};
use crate::tui::{
    keys::{self, Focus},
    view::Viewports,
};

impl Controller {
    pub(super) fn set_page(&mut self, page: Option<Page>) {
        self.panel_focused = page.is_some();
        self.page = page;
        if let Some((_, viewports)) = &mut self.viewports {
            viewports.dock = None;
        }
        self.painted_task = None;
        self.painted_plan = None;
    }

    pub(super) fn page_has_focus(&self) -> bool {
        self.modal.is_some() || (self.panel_focused && self.page.is_some())
    }

    pub(super) fn set_modal(&mut self, modal: Option<Modal>) {
        self.modal = modal;
        self.painted_review = None;
        self.painted_plan = None;
        self.painted_question = None;
        self.painted_task = None;
        self.viewports = None;
    }

    pub(super) fn dismiss_modal(&mut self) {
        self.set_modal(None);
        self.refresh_activity_picker();
    }

    pub(super) fn viewports(&self) -> Option<&Viewports> {
        self.viewports
            .as_ref()
            .and_then(|(id, viewports)| (*id == self.current).then_some(viewports))
    }

    pub(super) fn toggle_panel_focus(&mut self) {
        if self.page_has_focus() {
            if self.viewports().is_some_and(|view| view.dock.is_some()) {
                self.focus_conversation(self.session().focus);
            }
        } else if self.page.is_some() {
            self.panel_focused = true;
        }
    }

    pub(super) fn focus_conversation(&mut self, focus: Focus) {
        self.panel_focused = false;
        self.painted_task = None;
        if let Some(Page::Pick(picker)) = &mut self.page {
            picker.accept_after_load = false;
        }
        self.session_mut().focus = focus;
    }

    pub(super) fn panel_focus_key(&self) -> Option<String> {
        if self.modal.is_some() {
            return None;
        }
        let page = self.page.as_ref()?;
        let session = self.session();
        let keys = &session.engine.config.settings.ui.keys;
        let matches = |binding: &KeyBinding| binding.action() == "panel.focus";
        if !self.page_has_focus() {
            if self.submap_label().is_some() {
                return None;
            }
            return keys::key_for(keys, session.focus, session.editor.normal, "panel.focus");
        }
        match page {
            Page::Pick(picker) => keys::key_for_picker(keys, picker.kind.context(), matches),
            Page::Detail { .. } | Page::TaskDetail(_) => keys::key_in(&keys.detail, matches),
            Page::Plan(_) => keys::key_in(&keys.plan, matches),
        }
    }
}
use alsvith_local::config::KeyBinding;
