use std::collections::BTreeSet;

use alsvith_core::question::{
    Answer, MAX_ANSWER_BYTES, Question, QuestionForm, QuestionMode, QuestionReply,
};
use anyhow::Result;

use super::composer::Editor;

#[derive(Default)]
pub(super) struct DraftAnswer {
    pub cursor: usize,
    pub selected: BTreeSet<usize>,
    pub editor: Editor,
    pub text_mode: bool,
}

impl DraftAnswer {
    pub(super) fn answer(&self, question: &Question) -> Result<Answer> {
        let answer = if self.text_mode {
            Answer::Text(self.editor.text().into())
        } else if question.mode == QuestionMode::Single {
            Answer::Choices(vec![question.choices[self.cursor].id.clone()])
        } else {
            Answer::Choices(
                self.selected
                    .iter()
                    .map(|&index| question.choices[index].id.clone())
                    .collect(),
            )
        };
        question.validate_answer(&answer)?;
        Ok(answer)
    }
}

pub(super) struct Questionnaire {
    form: QuestionForm,
    drafts: Vec<DraftAnswer>,
    pub index: usize,
    pub scroll: Option<usize>,
}

impl Questionnaire {
    pub(super) fn new(form: QuestionForm) -> Result<Self> {
        form.validate()?;
        let drafts = form
            .questions
            .iter()
            .map(|question| DraftAnswer {
                text_mode: question.mode == QuestionMode::Text,
                ..DraftAnswer::default()
            })
            .collect();
        Ok(Self {
            form,
            drafts,
            index: 0,
            scroll: Some(0),
        })
    }

    pub(super) fn current(&self) -> (&Question, &DraftAnswer) {
        (&self.form.questions[self.index], &self.drafts[self.index])
    }

    pub(super) fn matches(&self, form: &QuestionForm) -> bool {
        &self.form == form
    }

    pub(super) fn count(&self) -> usize {
        self.drafts.len()
    }

    pub(super) fn advance(&mut self) -> Result<Option<QuestionReply>> {
        let (question, draft) = self.current();
        draft.answer(question)?;
        if self.index + 1 < self.count() {
            self.index += 1;
            self.scroll = Some(0);
            return Ok(None);
        }
        let answers = self
            .form
            .questions
            .iter()
            .zip(&self.drafts)
            .map(|(question, draft)| Ok((question.id.clone(), draft.answer(question)?)))
            .collect::<Result<_>>()?;
        Ok(Some(QuestionReply::Answered { answers }))
    }

    pub(super) fn previous(&mut self) {
        self.index = self.index.saturating_sub(1);
        self.scroll = Some(0);
    }

    pub(super) fn toggle_mode(&mut self) {
        let question = &self.form.questions[self.index];
        if question.mode != QuestionMode::Text && question.accepts_text() {
            let draft = &mut self.drafts[self.index];
            draft.text_mode = !draft.text_mode;
            self.scroll = None;
        }
    }

    pub(super) fn move_selection(&mut self, delta: isize, width: usize) {
        let draft = &mut self.drafts[self.index];
        if draft.text_mode {
            draft.editor.vertical(delta, width);
        } else {
            draft.cursor = draft.cursor.saturating_add_signed(delta).min(
                self.form.questions[self.index]
                    .choices
                    .len()
                    .saturating_sub(1),
            );
        }
        self.scroll = None;
    }

    pub(super) fn toggle_choice(&mut self) {
        let draft = &mut self.drafts[self.index];
        if draft.text_mode {
            self.insert(" ");
        } else if self.form.questions[self.index].mode == QuestionMode::Multiple
            && !draft.selected.remove(&draft.cursor)
        {
            draft.selected.insert(draft.cursor);
        }
        self.scroll = None;
    }

    pub(super) fn editor(&mut self) -> Option<&mut Editor> {
        let draft = &mut self.drafts[self.index];
        self.scroll = None;
        draft.text_mode.then_some(&mut draft.editor)
    }

    pub(super) fn insert(&mut self, text: &str) {
        if let Some(editor) = self.editor() {
            let room = MAX_ANSWER_BYTES.saturating_sub(editor.text().len());
            editor.insert(&text[..text.floor_char_boundary(room.min(text.len()))]);
        }
    }
}
