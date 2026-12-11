use anyhow::{Result, ensure};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{
    Call, Event, EventBody, Status, ToolResult,
    question::{QuestionForm, QuestionReply, QuestionRequest, QuestionResponse},
};

use super::{CallOutcome, Run, journal::steered_result};

enum Wait {
    Steered,
    Journal(Option<Event>),
    Reply(QuestionReply),
}

impl Run<'_> {
    pub(super) async fn dispatch_question(
        &self,
        run: Uuid,
        call: &Call,
        id: Uuid,
        form: QuestionForm,
        deadline: Instant,
    ) -> Result<CallOutcome> {
        let question = QuestionRequest {
            id,
            call_id: call.id.clone(),
            tool: call.name.clone(),
            form,
        };
        self.commit(
            run,
            EventBody::QuestionAsked {
                question: Box::new(question.clone()),
            },
        )
        .await?;
        let observed = self.limits().while_running(deadline, async {
            tokio::select! {
                biased;
                correction = self.wait_for_correction(run) => correction.map(|()| Wait::Steered),
                reply = self.wait_for_reply(&question) => reply,
            }
        }).await;
        let result = match observed {
            Err(stop) => return Ok(CallOutcome::BeforeReceipt(stop)),
            Ok(Err(error)) => return Err(error),
            Ok(Ok(Wait::Steered)) => steered_result(call),
            Ok(Ok(Wait::Journal(None))) => ToolResult::for_call(
                call,
                Status::Denied,
                "operator response was unavailable".into(),
                None,
            ),
            Ok(Ok(Wait::Journal(Some(event)))) => {
                ensure!(
                    event.session_id == self.session_id
                        && event.run_id == run
                        && event.sequence.is_some(),
                    "question reply belongs to another execution"
                );
                let EventBody::QuestionReplied {
                    id: response_id,
                    reply,
                } = &event.body
                else {
                    anyhow::bail!("expected a committed question reply");
                };
                ensure!(
                    *response_id == id,
                    "question reply does not match its request"
                );
                let result = question.result(reply)?;
                (self.emit)(event);
                result
            }
            Ok(Ok(Wait::Reply(reply))) => {
                let result = question.result(&reply)?;
                self.commit(run, EventBody::QuestionReplied { id, reply })
                    .await?;
                result
            }
        };
        self.record_result(run, None, result)
            .await
            .map(CallOutcome::Continue)
    }

    async fn wait_for_reply(&self, question: &QuestionRequest) -> Result<Wait> {
        match self.reviewer.ask_question(question).await {
            QuestionResponse::Journal => self
                .journal
                .await_question(question)
                .await
                .map(Wait::Journal),
            QuestionResponse::Reply(reply) => Ok(Wait::Reply(reply)),
            QuestionResponse::Unavailable => Ok(Wait::Journal(None)),
        }
    }
}
