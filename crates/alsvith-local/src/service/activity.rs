use alsvith_protocol::{Receipt, Review, ReviewTarget, SessionActivity, TaskActivity, TaskTarget};
use anyhow::Result;
use uuid::Uuid;

use crate::store::{ActivityScope, TaskRow, WorkspaceFilter};

use super::{SessionService, project};

pub struct TaskDetail {
    pub task: TaskActivity,
    pub answer: Option<String>,
}

pub struct WorkspaceTask {
    pub task: TaskActivity,
    pub workspace: Option<String>,
    pub child: bool,
}

impl SessionService {
    pub async fn active_tasks(&self, filter: WorkspaceFilter) -> Result<Vec<WorkspaceTask>> {
        Ok(self
            .store
            .active_activity_rows(filter)
            .await?
            .into_iter()
            .map(|(task, workspace, child)| WorkspaceTask {
                task: task_activity(task),
                workspace,
                child,
            })
            .collect())
    }

    pub async fn activity(&self, session: Uuid) -> Result<SessionActivity> {
        let rows = self.store.activity_rows(session).await?;
        Ok(SessionActivity {
            session_id: session,
            committed_through: rows.committed_through,
            conversation_view: rows.conversation_view,
            queued: rows.queued,
            parent: rows.parent.map(task_activity),
            children: rows.children.into_iter().map(task_activity).collect(),
            reviews: rows.reviews,
            questions: rows.questions,
        })
    }

    pub async fn activity_detail(&self, parent: Uuid, task: TaskTarget) -> Result<TaskDetail> {
        let (row, answer) = self
            .store
            .activity_detail(ActivityScope { parent, task })
            .await?;
        Ok(TaskDetail {
            task: task_activity(row),
            answer,
        })
    }

    pub async fn cancel_activity(&self, parent: Uuid, task: TaskTarget) -> Result<Receipt> {
        Ok(project::receipt(
            self.store
                .cancel_activity(ActivityScope { parent, task })
                .await?,
        ))
    }

    pub async fn activity_review(&self, parent: Uuid, target: ReviewTarget) -> Result<Review> {
        Ok(project::review(
            self.store
                .activity_review(
                    ActivityScope {
                        parent,
                        task: target.task,
                    },
                    target.id,
                )
                .await?,
        ))
    }

    pub async fn decide_activity_review(
        &self,
        parent: Uuid,
        target: ReviewTarget,
        approved: bool,
        remember: Option<alsvith_protocol::RememberApproval>,
    ) -> Result<Review> {
        Ok(project::review(
            self.store
                .decide_activity_review(
                    ActivityScope {
                        parent,
                        task: target.task,
                    },
                    target.id,
                    approved,
                    remember,
                )
                .await?,
        ))
    }
}

fn task_activity(row: TaskRow) -> TaskActivity {
    let TaskRow { mut receipt, phase } = row;
    let prompt = std::mem::take(&mut receipt.prompt_preview);
    if let Some(detail) = &mut receipt.detail {
        detail.truncate(detail.floor_char_boundary(2048));
    }
    TaskActivity {
        receipt: project::receipt(receipt),
        prompt,
        phase,
    }
}
