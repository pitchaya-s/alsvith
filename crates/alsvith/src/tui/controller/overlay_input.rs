use alsvith_local::config::ActionArgs;

use super::{Controller, Modal, Page};
use crate::tui::view::review_fits;

impl Controller {
    pub(super) fn overlay_binding(&mut self, chord: &str, press: Option<(u16, u16)>) -> bool {
        if matches!(self.modal, Some(Modal::Question(_))) {
            return self.question_binding(chord, press);
        }
        if self.modal.is_none() && matches!(self.page, Some(Page::Plan(_))) {
            return self.plan_binding(chord, press);
        }
        let keys = &self.session().engine.config.settings.ui.keys;
        let bindings = match &self.modal {
            Some(Modal::Review(_)) => &keys.review,
            Some(Modal::Restore(restore)) if restore.shows_review() => &keys.review,
            Some(Modal::Restore(_)) => &keys.detail,
            None if matches!(self.page, Some(Page::Detail { .. } | Page::TaskDetail(_))) => {
                &keys.detail
            }
            _ => return false,
        };
        let Some(binding) = bindings.get(chord) else {
            return false;
        };
        match binding.action() {
            "view.dismiss" if self.modal.is_some() => self.back_from_review(),
            "view.dismiss" => self.dismiss(),
            "panel.focus" => self.toggle_panel_focus(),
            "view.scroll" => {
                let delta = binding.args().map_or(1, ActionArgs::step_delta);
                if let Some(scroll) = self.overlay_scroll_mut() {
                    *scroll = scroll.saturating_add_signed(delta);
                }
            }
            "review.approve" if press.is_some_and(|(w, h)| review_fits(w, h)) => {
                if matches!(self.modal, Some(Modal::Restore(_))) {
                    self.confirm_restore();
                } else {
                    self.decide_review(true);
                }
            }
            "review.remember" if press.is_some_and(|(w, h)| review_fits(w, h)) => {
                let args = binding.args().cloned();
                self.prepare_remembered_review(args.as_ref());
            }
            "review.decline" if press.is_some() => {
                if matches!(self.modal, Some(Modal::Restore(_))) {
                    self.back_from_review();
                } else {
                    self.decide_review(false);
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn overlay_scroll_mut(&mut self) -> Option<&mut usize> {
        if let Some(modal) = &mut self.modal {
            return match modal {
                Modal::Review(review) => Some(&mut review.scroll),
                Modal::Restore(restore) => Some(&mut restore.scroll),
                Modal::Question(_) | Modal::Organization(_) => None,
            };
        }
        match self.page.as_mut()? {
            Page::Detail { scroll, .. } => Some(scroll),
            Page::TaskDetail(task) => Some(&mut task.scroll),
            Page::Plan(page) => Some(&mut page.scroll),
            Page::Pick(_) => None,
        }
    }
}
