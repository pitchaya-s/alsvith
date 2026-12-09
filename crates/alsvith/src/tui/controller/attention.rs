use std::collections::HashSet;

use alsvith_local::config::AlertKind;
use uuid::Uuid;

use super::Controller;
use crate::tui::window::{self, Alert};

/// What a user away from the terminal window may want to come back for.
#[derive(Clone, Copy)]
pub(super) enum Need {
    Approval,
    Answer,
    Finished,
    Failed,
}

pub(super) struct Attention {
    /// Whether the terminal window has focus. A terminal that reports no focus changes
    /// leaves this set, so it never raises an alert.
    focused: bool,
    /// Reviews and questions the user has already been told about.
    announced: HashSet<Uuid>,
}

impl Default for Attention {
    fn default() -> Self {
        Self {
            focused: true,
            announced: HashSet::new(),
        }
    }
}

impl Controller {
    pub(crate) fn window_focused(&mut self, focused: bool) {
        self.attention.focused = focused;
    }

    /// Alert once for each review or question of the open session that starts to wait.
    pub(super) fn alert_pending(&mut self) {
        let Some(activity) = &self.session().activity else {
            return;
        };
        let waiting: Vec<_> = activity
            .reviews
            .iter()
            .map(|review| (review.target.id, Need::Approval))
            .chain(
                activity
                    .questions
                    .iter()
                    .map(|question| (question.target.id, Need::Answer)),
            )
            .collect();
        let announced = &mut self.attention.announced;
        announced.retain(|id| waiting.iter().any(|(waiting, _)| waiting == id));
        let new = waiting
            .into_iter()
            .filter(|(id, _)| announced.insert(*id))
            .map(|(_, need)| need)
            .next_back();
        if let Some(need) = new {
            self.alert(self.current, need);
        }
    }

    /// Reach a user whose terminal window is in the background, as the session's settings say.
    pub(super) fn alert(&self, session: Uuid, need: Need) {
        if self.attention.focused {
            return;
        }
        let Some(view) = self.sessions.get(&session) else {
            return;
        };
        let alerts = &view.engine.config.settings.notifications.unfocused;
        let configured = match need {
            Need::Approval => &alerts.approval,
            Need::Answer => &alerts.question,
            Need::Finished => &alerts.finished,
            Need::Failed => &alerts.failed,
        };
        match configured.alert {
            AlertKind::Desktop => {
                window::alert(Alert::Desktop(&configured.text_for(&view.name)));
            }
            AlertKind::Bell => window::alert(Alert::Bell),
            AlertKind::None => {}
        }
    }
}
