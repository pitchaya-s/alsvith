use alsvith_local::{config::ConversationList, store::ConversationTarget};

use crate::tui::{
    controller::{Controller, Page, Update, edits::RestoreOperation},
    picker::{Choice, Kind, Selection},
};

const SAVED_LIMIT: u32 = 200;

impl Controller {
    pub(in crate::tui::controller) fn fetch_timeline(&mut self) {
        let Some(Page::Pick(picker)) = &self.page else {
            return;
        };
        let Kind::Timeline { list, .. } = picker.kind else {
            return;
        };
        let view = self.session();
        if !view.opened {
            return;
        }
        let id = view.id;
        let store = view.engine.store.clone();
        let request = self.next_request();
        let Some(Page::Pick(picker)) = &mut self.page else {
            return;
        };
        picker.request = request;
        picker.loading = true;
        let tx = self.tx.settled.clone();
        let job = tokio::spawn(async move {
            let mut limited = false;
            let result =
                match list {
                    ConversationList::Turns => store.fork_points(id).await.map(|points| {
                        points
                            .into_iter()
                            .map(|point| Choice {
                                primary: point.prompt,
                                detail: format!(
                                    "Event {} · {}",
                                    point.sequence,
                                    point.outcome.replace('_', " ")
                                ),
                                select: Selection::Conversation(ConversationTarget::Before {
                                    sequence: point.sequence,
                                }),
                            })
                            .collect()
                    }),
                    ConversationList::Saved => store
                        .conversation_views(id, SAVED_LIMIT + 1)
                        .await
                        .map(|mut entries| {
                            limited = entries.len() > SAVED_LIMIT as usize;
                            entries.truncate(SAVED_LIMIT as usize);
                            entries
                                .into_iter()
                                .map(|entry| Choice {
                                    primary: entry.label,
                                    detail: format!(
                                        "{} · through event {} · {}",
                                        entry.created_at,
                                        entry.closed_through,
                                        &entry.id.simple().to_string()[..8]
                                    ),
                                    select: Selection::Conversation(ConversationTarget::Saved {
                                        view: entry.id,
                                    }),
                                })
                                .collect()
                        }),
                };
            let _ = tx.send(Update::Choices(request, result, limited));
        });
        picker.track_search(job.abort_handle());
    }

    pub(in crate::tui::controller) fn select_conversation(&mut self, target: ConversationTarget) {
        let stage_prompt = matches!(
            &self.page,
            Some(Page::Pick(picker)) if matches!(picker.kind, Kind::Timeline { stage_prompt: true, .. })
        );
        self.open_revision(RestoreOperation::Conversation {
            target,
            stage_prompt,
        });
    }
}
