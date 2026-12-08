use alsvith_local::{
    config::ListScope,
    service::{SessionService, WorkspaceTask},
};
use anyhow::Result;

use crate::{safe_text, tui::picker::Kind};

use super::super::{Controller, Page, Update};

impl Controller {
    pub(in crate::tui) fn refresh_scoped_tasks(&mut self) {
        let Some(Page::Pick(picker)) = &self.page else {
            return;
        };
        let Kind::Tasks { scope, .. } = picker.kind else {
            return;
        };
        if scope == ListScope::Session || picker.scoped_tasks_pending {
            return;
        }
        let filter = self.workspace_filter(scope);
        let service = SessionService::new(self.session().engine.store.clone());
        let tx = self.tx.settled.clone();
        let request = self.next_request();
        let Some(Page::Pick(picker)) = &mut self.page else {
            return;
        };
        picker.request = request;
        picker.scoped_tasks_pending = true;
        let job = tokio::spawn(async move {
            let _ = tx.send(Update::ScopedTasks(
                request,
                service.active_tasks(filter).await,
            ));
        });
        picker.track_search(job.abort_handle());
    }

    pub(in crate::tui::controller) fn scoped_tasks_loaded(
        &mut self,
        request: u64,
        result: Result<Vec<WorkspaceTask>>,
    ) {
        let picker = match &mut self.page {
            Some(Page::Pick(picker)) => Some(picker),
            Some(Page::TaskDetail(task)) => task.back.as_mut(),
            _ => None,
        };
        let Some(picker) = picker.filter(|picker| picker.request == request) else {
            return;
        };
        picker.scoped_tasks_pending = false;
        match result {
            Ok(tasks) => picker.scoped_tasks = tasks,
            Err(error) => {
                picker.notice = Some(safe_text(&format!("Cannot list tasks · {error:#}")))
            }
        }
        self.refresh_activity_picker();
    }
}
