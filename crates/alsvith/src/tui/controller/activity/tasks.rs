use alsvith_local::{
    config::{ListScope, TaskChildren},
    service::{SessionService, TaskDetail, WorkspaceTask},
};
use alsvith_protocol::{Receipt, SessionActivity, Status, TaskActivity, TaskPhase, TaskTarget};
use anyhow::Result;
use std::path::Path;
use uuid::Uuid;

use crate::{
    safe_text,
    tui::{
        picker::{Choice, Picker, Selection},
        state::{Session, first_line},
        view::{InspectorTask, Overlay},
    },
};

use super::super::{Controller, Page, Update};

const ANSWER_PREVIEW_BYTES: usize = 16 * 1024;

pub(in crate::tui::controller) struct TaskPage {
    target: TaskTarget,
    pub back: Option<Box<Picker>>,
    pub scroll: usize,
    title: String,
    body: String,
    task: Option<TaskActivity>,
    needs_review: bool,
    loading: bool,
    refresh_after_load: bool,
}

impl TaskPage {
    pub(crate) fn overlay(&self) -> Overlay<'_> {
        Overlay::Detail {
            title: &self.title,
            body: &self.body,
            scroll: self.scroll,
            dockable: true,
            diff: false,
        }
    }
}

impl Controller {
    pub(in crate::tui::controller) fn local_activity_target(&self) -> Option<TaskTarget> {
        let session = self.session();
        Some(TaskTarget {
            session_id: session.id,
            request_id: session.task.as_ref()?.request?,
        })
    }

    pub(in crate::tui::controller) fn inspector_tasks(&self) -> Vec<InspectorTask> {
        let session = self.session();
        let mut rows = Vec::new();
        let activity = session.activity.as_ref();
        let inspector_row = |choice: Choice, target: Option<TaskTarget>| InspectorTask {
            label: choice.primary,
            detail: choice.detail,
            target,
            needs_attention: target.zip(activity).is_some_and(|(target, activity)| {
                activity.review_for(target).is_some()
                    || activity
                        .questions
                        .iter()
                        .any(|question| question.target.task == target)
            }),
        };
        if session.task.is_some() {
            rows.push(inspector_row(
                local_task(session),
                self.local_activity_target(),
            ));
        }
        if let Some(activity) = activity {
            for task in activity
                .active()
                .filter(|task| session.task.is_none() || task.receipt.session_id != session.id)
            {
                rows.push(inspector_row(
                    durable_task(activity, task),
                    Some(task.receipt.target()),
                ));
            }
        }
        rows.sort_by_key(|task| !task.needs_attention);
        rows
    }

    pub(in crate::tui::controller) fn task_choices(
        &self,
        children: TaskChildren,
        scope: ListScope,
        others: &[WorkspaceTask],
    ) -> Vec<Choice> {
        let view = self.session();
        let activity = view.activity.as_ref();
        let mut choices = Vec::new();
        if view.task.is_some() {
            choices.push(local_task(view));
        } else if let Some((activity, parent)) =
            activity.and_then(|activity| activity.parent.as_ref().map(|parent| (activity, parent)))
        {
            choices.push(durable_task(activity, parent));
        } else if view.opened {
            choices.push(local_task(view));
        }
        if let Some(activity) = activity {
            choices.extend(
                activity
                    .children
                    .iter()
                    .filter(|task| match children {
                        TaskChildren::Recent => true,
                        TaskChildren::Active => task.receipt.status.is_active(),
                        TaskChildren::Hidden => false,
                    })
                    .map(|task| durable_task(activity, task)),
            );
        }
        if scope != ListScope::Session {
            let filter = self.workspace_filter(scope);
            choices.extend(
                self.sessions
                    .values()
                    .filter(|session| {
                        session.id != view.id
                            && session.task.is_some()
                            && filter.includes(session.engine.workspace.as_deref())
                    })
                    .map(local_task),
            );
            choices.extend(others.iter().filter_map(|item| {
                let id = item.task.receipt.session_id;
                (id != view.id
                    && (children != TaskChildren::Hidden || !item.child)
                    && !activity.is_some_and(|activity| {
                        activity
                            .children
                            .iter()
                            .any(|child| child.receipt.session_id == id)
                    })
                    && self
                        .sessions
                        .get(&id)
                        .is_none_or(|session| session.task.is_none()))
                .then(|| other_task(item))
            }));
        }
        choices
    }

    pub(in crate::tui::controller) fn open_activity_task(
        &mut self,
        target: TaskTarget,
        back: Option<Box<Picker>>,
    ) {
        if let Some(review) = self
            .session()
            .activity
            .as_ref()
            .and_then(|activity| activity.review_for(target))
        {
            self.open_review(review.target, back);
            return;
        }
        if let Some(question) = self.session().activity.as_ref().and_then(|activity| {
            activity
                .questions
                .iter()
                .find(|question| question.target.task == target)
                .map(|question| question.target)
        }) {
            if let Some(picker) = back {
                self.set_page(Some(Page::Pick(picker)));
            }
            self.open_question(question);
            return;
        }
        self.set_page(Some(Page::TaskDetail(Box::new(TaskPage {
            target,
            back,
            scroll: 0,
            title: "Loading task".into(),
            body: String::new(),
            task: None,
            needs_review: false,
            loading: false,
            refresh_after_load: false,
        }))));
        self.fetch_task_detail();
    }

    fn fetch_task_detail(&mut self) {
        let Some(Page::TaskDetail(page)) = &mut self.page else {
            return;
        };
        if page.loading {
            page.refresh_after_load = true;
            return;
        }
        page.loading = true;
        let target = page.target;
        let parent = self.current;
        let service = SessionService::new(self.session().engine.store.clone());
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let result = service.activity_detail(parent, target).await.map(Box::new);
            let _ = tx.send(Update::ActivityDetail(parent, target, result));
        });
    }

    pub(super) fn sync_task_detail(&mut self) {
        let Some(Page::TaskDetail(page)) = &self.page else {
            return;
        };
        let Some(activity) = self.session().activity.as_ref() else {
            return;
        };
        if activity
            .parent
            .iter()
            .chain(&activity.children)
            .find(|task| task.receipt.target() == page.target)
            .is_some_and(|task| page.task.as_ref() != Some(task))
            || page.needs_review != activity.review_for(page.target).is_some()
        {
            self.fetch_task_detail();
        }
    }

    pub(in crate::tui::controller) fn activity_detail_loaded(
        &mut self,
        parent: Uuid,
        task: TaskTarget,
        result: Result<Box<TaskDetail>>,
    ) {
        if self.current != parent
            || !matches!(&self.page, Some(Page::TaskDetail(page)) if page.target == task)
        {
            return;
        }
        let needs_review = self
            .session()
            .activity
            .as_ref()
            .is_some_and(|activity| activity.review_for(task).is_some());
        let Some(Page::TaskDetail(page)) = &mut self.page else {
            return;
        };
        page.loading = false;
        let refresh = std::mem::take(&mut page.refresh_after_load);
        page.needs_review = needs_review;
        match result {
            Ok(detail) => {
                let TaskDetail { task, answer } = *detail;
                let receipt = &task.receipt;
                let kind = if receipt.session_id == parent {
                    "Task"
                } else {
                    "Child"
                };
                page.title = safe_text(&format!("{kind} · {}", receipt.profile));
                let mut body = format!(
                    "{}\n{}\n\nSession {}\nRequest {}",
                    task_status(&task, needs_review),
                    task.prompt,
                    receipt.session_id,
                    receipt.request_id
                );
                if let Some(detail) = &receipt.detail {
                    body.push_str("\n\n");
                    body.push_str(detail);
                }
                if let Some(mut answer) = answer {
                    let truncated = answer.len() > ANSWER_PREVIEW_BYTES;
                    answer.truncate(answer.floor_char_boundary(ANSWER_PREVIEW_BYTES));
                    body.push_str("\n\nAnswer\n");
                    body.push_str(&answer);
                    if truncated {
                        body.push_str("\n\nPreview shortened · open the child conversation for the full answer.");
                    }
                }
                page.body = safe_text(&body);
                page.task = Some(task);
            }
            Err(error) => {
                page.title = "Cannot load task".into();
                page.body = safe_text(&format!("{error:#}"));
            }
        }
        if refresh {
            self.sync_task_detail();
        }
    }

    pub(in crate::tui::controller) fn cancel_activity(&mut self, parent: Uuid, task: TaskTarget) {
        if self.painted_task != Some(task) {
            return;
        }
        let observer = self.current;
        let service = SessionService::new(self.session().engine.store.clone());
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let _ = tx.send(Update::ActivityCancelled(
                observer,
                service.cancel_activity(parent, task).await,
            ));
        });
    }

    pub(in crate::tui::controller) fn activity_cancelled(
        &mut self,
        parent: Uuid,
        result: Result<Receipt>,
    ) {
        if self.current != parent {
            return;
        }
        if let Err(error) = result {
            self.activity_notice(format!("Cannot cancel task · {error:#}"));
        }
        self.refresh_activity_now();
        self.refresh_scoped_tasks();
    }
}

fn other_task(item: &WorkspaceTask) -> Choice {
    let workspace = item
        .workspace
        .as_deref()
        .and_then(|path| Path::new(path).file_name())
        .and_then(|name| name.to_str())
        .unwrap_or("Personal");
    let task = &item.task;
    Choice {
        primary: task_label(task),
        detail: format!("{} · {workspace}", task_status(task, false)),
        select: Selection::ObserveTask(task.receipt.target()),
    }
}

fn local_task(view: &Session) -> Choice {
    Choice {
        primary: view
            .task
            .as_ref()
            .map_or_else(|| view.name.clone(), |task| task.label.clone()),
        detail: format!("{} · {}", view.engine.profile, view.task_status()),
        select: Selection::Task(view.id),
    }
}

fn durable_task(activity: &SessionActivity, task: &TaskActivity) -> Choice {
    let needs_review = activity.review_for(task.receipt.target()).is_some();
    let child = task.receipt.session_id != activity.session_id;
    let mut primary = task_label(task);
    if child {
        primary.insert_str(0, "Child · ");
    }
    Choice {
        primary,
        detail: format!(
            "{} · {}",
            task_status(task, needs_review),
            task.receipt.profile
        ),
        select: Selection::ActivityTask(task.receipt.target()),
    }
}

pub(in crate::tui::controller) fn task_label(task: &TaskActivity) -> String {
    first_line(&task.prompt)
}

fn task_status(task: &TaskActivity, needs_review: bool) -> String {
    match task.receipt.status {
        Status::Running if task.receipt.cancel_requested => "Cancelling".into(),
        Status::Running if needs_review => "Needs approval".into(),
        Status::Running if task.receipt.pause_requested && task.phase != TaskPhase::Paused => {
            "Pause requested".into()
        }
        Status::Running => match &task.phase {
            TaskPhase::Model => "Waiting for model".into(),
            TaskPhase::Tool(tool) => format!("Running {tool}"),
            TaskPhase::Question => "Waiting for answer".into(),
            TaskPhase::Paused => "Paused".into(),
            TaskPhase::Starting => "Running".into(),
        },
        Status::NeedsReconciliation => "Effect pending".into(),
        status => status.as_str().into(),
    }
}
