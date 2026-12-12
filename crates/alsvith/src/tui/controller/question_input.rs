use alsvith_core::question::QuestionReply;
use alsvith_local::config::ActionArgs;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::{
    safe_text,
    tui::{keys, view::question_fits},
};

use super::{Controller, Modal};

impl Controller {
    pub(super) fn question_binding(&mut self, chord: &str, press: Option<(u16, u16)>) -> bool {
        let binding = self
            .session()
            .engine
            .config
            .settings
            .ui
            .keys
            .question
            .get(chord)
            .cloned();
        let Some(binding) = binding else {
            return false;
        };
        if binding.action() == "view.dismiss" {
            self.defer_question();
            return true;
        }
        let Some(Modal::Question(page)) = &mut self.modal else {
            return false;
        };
        let Some(form) = page.form.as_mut().filter(|_| !page.sending) else {
            return true;
        };
        let viewport = self
            .painted_question
            .filter(|(id, view)| *id == page.target && view.index == form.index)
            .map(|(_, view)| view);
        let ready = viewport.is_some_and(|view| view.ready)
            && press.is_some_and(|(w, h)| question_fits(w, h));
        let delta = binding.args().map_or(1, ActionArgs::step_delta);
        page.notice = None;
        match binding.action() {
            "question.move" => form.move_selection(delta, viewport.map_or(80, |view| view.width)),
            "view.scroll" | "question.scroll" => {
                if let Some(view) = viewport {
                    let top = form.scroll.unwrap_or(view.top).min(view.limit);
                    form.scroll = Some(top.saturating_add_signed(delta).min(view.limit));
                }
            }
            "question.previous" => form.previous(),
            "question.toggle" => form.toggle_choice(),
            "question.mode" => form.toggle_mode(),
            "question.newline" => form.insert("\n"),
            "question.skip" if ready => self.send_question_reply(QuestionReply::Skipped),
            "question.accept" if ready => match form.advance() {
                Ok(Some(reply)) => self.send_question_reply(reply),
                Ok(None) => {}
                Err(error) => page.notice = Some(safe_text(&format!("{error:#}"))),
            },
            _ => {}
        }
        true
    }

    pub(super) fn question_key(&mut self, key: KeyEvent, width: u16, height: u16) {
        let press = (key.kind == KeyEventKind::Press).then_some((width, height));
        if let Some(chord) = keys::chord(key)
            && self.question_binding(&chord, press)
        {
            return;
        }
        let Some(Modal::Question(page)) = &mut self.modal else {
            return;
        };
        let Some(form) = page.form.as_mut().filter(|_| !page.sending) else {
            return;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if let KeyCode::Char(ch) = key.code
            && plain
            && !ch.is_control()
        {
            form.insert(&safe_text(ch.encode_utf8(&mut [0; 4])));
            return;
        }
        let Some(editor) = form.editor() else {
            return;
        };
        match key.code {
            KeyCode::Left if ctrl => editor.word_left(),
            KeyCode::Right if ctrl => editor.word_right(),
            KeyCode::Left => editor.left(),
            KeyCode::Right => editor.right(),
            KeyCode::Home => editor.home(),
            KeyCode::End => editor.end(),
            KeyCode::Char('a') if ctrl => editor.home(),
            KeyCode::Char('e') if ctrl => editor.end(),
            KeyCode::Char('z') if ctrl => editor.undo(),
            KeyCode::Backspace => editor.backspace(),
            KeyCode::Delete => editor.delete(),
            _ => {}
        }
    }
}
