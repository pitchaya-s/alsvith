use alsvith_core::question::QuestionReply;
use alsvith_protocol::{QuestionRecord, QuestionTarget};
use anyhow::{Result, ensure};
use uuid::Uuid;

use crate::store::{ActivityScope, PendingQuestion};

use super::SessionService;

impl SessionService {
    pub async fn list_questions(&self, session: Uuid) -> Result<Vec<QuestionRecord>> {
        self.store
            .pending_questions(session)
            .await?
            .into_iter()
            .map(project)
            .collect()
    }

    pub async fn question(&self, id: Uuid) -> Result<QuestionRecord> {
        project(self.store.pending_question(id, None).await?)
    }

    pub async fn answer_question(&self, id: Uuid, reply: QuestionReply) -> Result<QuestionRecord> {
        project(self.store.answer_question(id, None, reply).await?)
    }

    pub async fn activity_question(
        &self,
        parent: Uuid,
        target: QuestionTarget,
    ) -> Result<QuestionRecord> {
        let entry = self
            .store
            .pending_question(
                target.id,
                Some(ActivityScope {
                    parent,
                    task: target.task,
                }),
            )
            .await?;
        ensure!(entry.reply.is_none(), "this question already has a reply");
        project(entry)
    }

    pub async fn answer_activity_question(
        &self,
        parent: Uuid,
        target: QuestionTarget,
        reply: QuestionReply,
    ) -> Result<QuestionRecord> {
        project(
            self.store
                .answer_question(
                    target.id,
                    Some(ActivityScope {
                        parent,
                        task: target.task,
                    }),
                    reply,
                )
                .await?,
        )
    }
}

fn project(entry: PendingQuestion) -> Result<QuestionRecord> {
    Ok(QuestionRecord {
        target: entry.target,
        run_id: entry.run,
        sequence: entry.sequence,
        form: serde_json::to_value(entry.question.form)?,
        reply: entry.reply.map(serde_json::to_value).transpose()?,
    })
}
