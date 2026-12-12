use alsvith_core::question::{QuestionForm, QuestionReply};
use alsvith_local::{
    config::{ActionArgs, PromptAutoOpen},
    service::SessionService,
};
use alsvith_protocol::{QuestionRecord, QuestionTarget};
use anyhow::Result;
use uuid::Uuid;

use crate::{
    safe_text,
    tui::{
        picker::{Choice, Kind, Selection},
        questionnaire::Questionnaire,
        view::{Overlay, QuestionView},
    },
};

use super::{Controller, Modal, Update};

pub(super) struct QuestionPage {
    pub target: QuestionTarget,
    pub form: Option<Questionnaire>,
    origin: Option<String>,
    pub notice: Option<String>,
    pub sending: bool,
}

impl QuestionPage {
    pub(super) fn overlay<'a>(&'a self, recipient: &'a str) -> Overlay<'a> {
        Overlay::Question(QuestionView {
            form: self.form.as_ref(),
            recipient,
            origin: self.origin.as_deref(),
            notice: self.notice.as_deref(),
            sending: self.sending,
        })
    }
}

impl Controller {
    pub(super) fn open_questions(&mut self, query: &str, args: &ActionArgs) {
        let single = self.session().activity.as_ref().and_then(|activity| {
            match activity.questions.as_slice() {
                [question] => Some(question.target),
                _ => None,
            }
        });
        if let Some(target) = single
            && query.is_empty()
            && args.sort_by.is_none()
            && args.placement.is_none()
            && !args.list.unwrap_or(false)
        {
            self.open_question(target);
            return;
        }
        self.open_picker(
            Kind::Questions,
            query.into(),
            None,
            args.sort_by,
            args.placement,
        );
        self.refresh_activity_now();
    }

    pub(super) fn question_choices(&self) -> Vec<Choice> {
        let session = self.session();
        let Some(activity) = &session.activity else {
            return Vec::new();
        };
        activity
            .questions
            .iter()
            .map(|question| {
                let origin = activity
                    .children
                    .iter()
                    .find(|task| task.receipt.target() == question.target.task)
                    .map_or_else(
                        || "Conversation".into(),
                        |task| format!("Child {} · {}", task.receipt.profile, task.prompt),
                    );
                let count = question.count;
                Choice {
                    primary: safe_text(&origin),
                    detail: format!(
                        "{count} {} · {}",
                        if count == 1 { "question" } else { "questions" },
                        question.target.id
                    ),
                    select: Selection::Question(question.target),
                }
            })
            .collect()
    }

    pub(super) fn open_question(&mut self, target: QuestionTarget) {
        let session = self.current;
        let service = SessionService::new(self.session().engine.store.clone());
        let origin = self.session().activity.as_ref().and_then(|activity| {
            activity
                .children
                .iter()
                .find(|task| task.receipt.target() == target.task)
                .map(|task| safe_text(&format!("Child {}", task.receipt.profile)))
        });
        let shown = &mut self.session_mut().shown_questions;
        if !shown.iter().any(|(id, _)| *id == target) {
            shown.push((target, None));
        }
        self.set_modal(Some(Modal::Question(Box::new(QuestionPage {
            target,
            form: None,
            origin,
            notice: None,
            sending: false,
        }))));
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let result = service.activity_question(session, target).await;
            let _ = tx.send(Update::QuestionLoaded(session, target, result));
        });
    }

    pub(super) fn defer_question(&mut self) {
        if let Some(Modal::Question(page)) = &mut self.modal
            && !page.sending
            && let Some(form) = page.form.take()
        {
            let target = page.target;
            if let Some((_, draft)) = self
                .session_mut()
                .shown_questions
                .iter_mut()
                .find(|(id, _)| *id == target)
            {
                *draft = Some(form);
            }
        }
        self.dismiss_modal();
    }

    pub(super) fn sync_questions(&mut self) -> bool {
        let closing = match &self.modal {
            Some(Modal::Question(page)) if !page.sending => Some(page.target),
            _ => None,
        };
        let session = self.session_mut();
        let Some(activity) = &session.activity else {
            return false;
        };
        session.shown_questions.retain(|(target, _)| {
            activity
                .questions
                .iter()
                .any(|question| question.target == *target)
        });
        let dismissed = closing.is_some_and(|target| {
            !activity
                .questions
                .iter()
                .any(|question| question.target == target)
        });
        if dismissed {
            self.dismiss_modal();
        }
        if self.page_has_focus() {
            return dismissed;
        }
        let session = self.session();
        let automatic = match session.engine.config.settings.ui.questions.auto_open {
            PromptAutoOpen::Local => session.task.is_some(),
            PromptAutoOpen::Always => true,
            PromptAutoOpen::Manual => false,
        };
        if automatic
            && let Some(question) = session
                .activity
                .iter()
                .flat_map(|activity| &activity.questions)
                .find(|question| {
                    !session
                        .shown_questions
                        .iter()
                        .any(|(target, _)| *target == question.target)
                })
        {
            self.open_question(question.target);
            return true;
        }
        dismissed
    }

    pub(super) fn question_loaded(
        &mut self,
        session: Uuid,
        target: QuestionTarget,
        result: Result<QuestionRecord>,
    ) {
        if self.current != session {
            return;
        }
        let Some(Modal::Question(page)) = &mut self.modal else {
            return;
        };
        if page.target != target || page.form.is_some() {
            return;
        }
        let form = result.and_then(|record| {
            anyhow::ensure!(
                record.target == target && record.reply.is_none(),
                "Question is no longer pending"
            );
            let form = serde_json::from_value::<QuestionForm>(record.form)?;
            // Restore only after a successful fetch for the exact task and form.
            let draft = self
                .sessions
                .get_mut(&session)
                .and_then(|state| {
                    state
                        .shown_questions
                        .iter_mut()
                        .find(|(id, _)| *id == target)
                })
                .and_then(|(_, draft)| draft.take());
            match draft {
                Some(draft) if draft.matches(&form) => Ok(draft),
                _ => Questionnaire::new(form),
            }
        });
        match form {
            Ok(form) => page.form = Some(form),
            Err(error) => {
                self.dismiss_modal();
                self.activity_notice(format!("Question unavailable · {error:#}"));
                self.refresh_activity_now();
            }
        }
    }

    pub(super) fn send_question_reply(&mut self, reply: QuestionReply) {
        let Some(Modal::Question(page)) = &mut self.modal else {
            return;
        };
        if page.sending {
            return;
        }
        page.sending = true;
        let target = page.target;
        let parent = self.current;
        let service = SessionService::new(self.session().engine.store.clone());
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let result = service
                .answer_activity_question(parent, target, reply)
                .await
                .map(|_| ());
            let _ = tx.send(Update::QuestionAnswered(parent, target, result));
        });
    }

    pub(super) fn question_answered(
        &mut self,
        parent: Uuid,
        target: QuestionTarget,
        result: Result<()>,
    ) {
        if self.current != parent {
            return;
        }
        match result {
            Ok(()) => {
                if let Some(activity) = &mut self.session_mut().activity {
                    activity
                        .questions
                        .retain(|question| question.target != target);
                }
                if matches!(&self.modal, Some(Modal::Question(page)) if page.target == target) {
                    self.dismiss_modal();
                }
            }
            Err(error) => {
                if let Some(Modal::Question(page)) = &mut self.modal
                    && page.target == target
                {
                    page.sending = false;
                    page.notice = Some(safe_text(&format!("Could not record answer · {error:#}")));
                }
            }
        }
        self.refresh_activity_now();
    }
}
