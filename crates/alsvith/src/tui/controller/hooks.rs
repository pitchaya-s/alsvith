use alsvith_core::EventBody;
use alsvith_local::config::hooks::{Intent, Lifecycle, Signal};
use uuid::Uuid;

use super::Controller;
use crate::tui::window::{self, Alert};

pub(super) fn lifecycle(body: &EventBody) -> Option<(Lifecycle, String, &'static str)> {
    Some(match body {
        EventBody::ModelStarted { .. } => (Lifecycle::ModelStarted, String::new(), ""),
        EventBody::ModelRetryScheduled { .. } => {
            (Lifecycle::ModelRetryScheduled, String::new(), "")
        }
        EventBody::ModelRequestFinished {
            fallback: Some(_), ..
        } => (Lifecycle::ModelFallback, String::new(), ""),
        EventBody::ApprovalRequired { review } => {
            (Lifecycle::ReviewRequested, review.tool.clone(), "")
        }
        EventBody::ToolFinished { result, .. } => (
            Lifecycle::ToolFinished,
            result.name.clone(),
            crate::tui::entry::status_name(result.status),
        ),
        // Whole workflow outcomes are delivered separately.
        _ => return None,
    })
}

impl Controller {
    pub(super) fn run_ui_hooks(&mut self, session: Uuid, signal: Signal<'_>) {
        let foreground = session == self.current;
        let Some(view) = self.sessions.get_mut(&session) else {
            return;
        };
        let hooks = &view.engine.config.settings.ui.hooks;
        let mut bell = false;
        let mut follow = false;
        for hook in hooks
            .iter()
            .filter(|hook| hook.matches(signal.event, &view.engine.profile, foreground))
        {
            match hook
                .effect
                .evaluate(signal, &view.engine.profile, foreground)
            {
                Ok(Some(Intent::Notice(text))) => view.notice = crate::safe_text(&text),
                Ok(Some(Intent::FollowTranscript)) if foreground => follow = true,
                Ok(Some(Intent::Bell)) => bell = true,
                Ok(_) => {}
                Err(error) => view.notice = crate::safe_text(&error.to_string()),
            }
        }
        if follow {
            view.follow_latest();
        }
        if bell {
            window::alert(Alert::Bell);
        }
    }
}
