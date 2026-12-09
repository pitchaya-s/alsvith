use alsvith_local::service::SessionService;
use alsvith_protocol::{ApprovalGrant, GrantState};
use anyhow::Result;
use uuid::Uuid;

use crate::{
    safe_text,
    tui::picker::{Choice, Kind, Selection},
};

use super::{Controller, Page, Update};

impl Controller {
    pub(super) fn fetch_grants(&mut self) {
        if !self.session().opened
            || !matches!(&self.page, Some(Page::Pick(picker)) if picker.kind == Kind::Grants)
        {
            return;
        }
        let session = self.current;
        let service = SessionService::new(self.session().engine.store.clone());
        let request = self.next_request();
        let Some(Page::Pick(picker)) = self.page.as_mut() else {
            return;
        };
        picker.request = request;
        picker.loading = true;
        let tx = self.tx.settled.clone();
        let job = tokio::spawn(async move {
            let choices = service.approval_grants(session).await.map(|grants| {
                grants
                    .into_iter()
                    .map(|grant| Choice {
                        primary: safe_text(&grant.summary),
                        detail: format!("{} · {}", grant.state.label(), grant.scope.label()),
                        select: Selection::Grant(grant),
                    })
                    .collect()
            });
            let _ = tx.send(Update::Choices(request, choices, false));
        });
        picker.track_search(job.abort_handle());
    }

    pub(super) fn inspect_grant(&mut self, grant: ApprovalGrant) {
        let lifetime = if grant.state == GrantState::Active {
            format!(" · {} seconds remaining", grant.seconds_left())
        } else {
            String::new()
        };
        let agent = grant.agent.as_deref().unwrap_or("Profile default");
        let body = format!(
            "{}\n{} · {}{lifetime}\n\nTool  {}\nProfile  {}\nAgent  {agent}\nReuses  {}\nRequest  {}\nApproval  {}",
            grant.summary,
            grant.state.label(),
            grant.scope.label(),
            grant.tool,
            grant.profile,
            grant.uses,
            grant.request_id,
            grant.id,
        );
        self.set_page(Some(Page::Detail {
            title: "Saved approval".into(),
            body: safe_text(&body),
            scroll: 0,
            diff: false,
        }));
    }

    pub(super) fn revoke_grant(&mut self, grant: Uuid) {
        let session = self.current;
        let service = SessionService::new(self.session().engine.store.clone());
        let tx = self.tx.settled.clone();
        if let Some(Page::Pick(picker)) = &mut self.page {
            picker.loading = true;
        }
        tokio::spawn(async move {
            let result = service.revoke_approval_grant(grant).await.map(|_| ());
            let _ = tx.send(Update::GrantRevoked(session, result));
        });
    }

    pub(super) fn grant_revoked(&mut self, session: Uuid, result: Result<()>) {
        if self.current != session {
            return;
        }
        let notice = match &result {
            Ok(()) => "Approval revoked".into(),
            Err(error) => safe_text(&format!("Could not revoke approval · {error:#}")),
        };
        if let Some(Page::Pick(picker)) = &mut self.page
            && picker.kind == Kind::Grants
        {
            picker.loading = false;
            picker.notice = Some(notice);
            if result.is_ok() {
                self.fetch_grants();
            }
        } else {
            self.set_notice(notice);
        }
    }
}
