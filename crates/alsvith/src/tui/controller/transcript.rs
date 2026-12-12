use std::time::Duration;

use alsvith_local::store::{MessageRole, TranscriptPage, TranscriptPosition};
use anyhow::Result;

use crate::{
    safe_text,
    tui::{
        keys::Focus,
        picker::{Choice, Selection},
    },
};

use super::{Controller, Page, Update};

impl Controller {
    pub(super) fn scroll_request(action: &str) -> Option<(isize, bool)> {
        match action {
            "transcript.scroll_up" => Some((-1, false)),
            "transcript.scroll_down" => Some((1, false)),
            "transcript.page_up" => Some((-1, true)),
            "transcript.page_down" => Some((1, true)),
            _ => None,
        }
    }

    pub(super) fn scroll_transcript(&mut self, direction: isize, page: bool) {
        let Some((id, viewports)) = self.viewports.as_ref() else {
            return;
        };
        let Some(viewport) = viewports
            .transcript
            .as_ref()
            .filter(|_| *id == self.current)
        else {
            return;
        };
        let session = self.sessions.get_mut(id).expect("active session exists");
        let ui = session.ui.clone();
        if direction < 0 {
            session.hold_stream();
        }
        let transcript = session.timeline_mut();
        viewport.scroll(transcript, &ui.presentation, direction, page);
        if transcript.tail() {
            transcript.discard_preview();
        }
    }

    pub(super) fn step_transcript(&mut self, direction: isize) {
        let view = self.session_mut();
        view.focus = Focus::Transcript;
        if !view.timeline_mut().step(direction) {
            self.page_transcript(direction > 0);
        }
    }

    pub(super) fn page_transcript(&mut self, forward: bool) {
        let view = self.session();
        let position = if forward {
            if !view.is_archived() {
                return;
            }
            view.timeline()
                .last_sequence()
                .map(TranscriptPosition::After)
        } else {
            view.timeline()
                .first_sequence()
                .map(TranscriptPosition::Before)
        };
        if let Some(position) = position {
            self.session_mut().focus = Focus::Transcript;
            self.load_transcript(position);
        }
    }

    /// List the saved messages of this conversation that contain the words typed so far.
    pub(super) fn fetch_found(&mut self) {
        let view = self.session();
        let id = view.id;
        let opened = view.opened;
        let store = view.engine.store.clone();
        let settings = view.engine.config.settings.ui.find.clone();
        let labels = &view.engine.config.settings.ui.presentation.labels;
        let named = |label: &str, fallback: &str| match label.trim() {
            "" => fallback.to_owned(),
            label => label.to_owned(),
        };
        let (user, model) = (
            named(&labels.user, "You"),
            named(&labels.assistant, "Model"),
        );
        let request = self.next_request();
        let Some(Page::Pick(picker)) = self.page.as_mut() else {
            return;
        };
        let query = picker.query.text().trim().to_owned();
        picker.request = request;
        // Earlier matches stay listed until the new ones arrive.
        if query.is_empty() || !opened {
            picker.choices.clear();
            picker.loading = false;
            return;
        }
        picker.loading = true;
        let tx = self.tx.settled.clone();
        let job = tokio::spawn(async move {
            // Wait for a pause in typing before searching.
            tokio::time::sleep(Duration::from_millis(120)).await;
            let result = store
                .find_in_conversation(id, &query, settings.limit)
                .await
                .map(|mut found| {
                    if !settings.newest_first {
                        found.reverse();
                    }
                    found
                        .into_iter()
                        .map(|found| {
                            let role = match found.role {
                                MessageRole::User => user.as_str(),
                                MessageRole::Steering => "Steering",
                                MessageRole::Model => model.as_str(),
                            };
                            Choice {
                                primary: safe_text(&found.excerpt.replace('\n', " ")),
                                detail: format!("{role} · event {}", found.sequence),
                                select: Selection::Message(found.sequence),
                            }
                        })
                        .collect()
                });
            let limited = result
                .as_ref()
                .is_ok_and(|choices: &Vec<Choice>| choices.len() == settings.limit as usize);
            let _ = tx.send(Update::Choices(request, result, limited));
        });
        picker.track_search(job.abort_handle());
    }

    pub(super) fn return_to_latest(&mut self) {
        self.next_request();
        let view = self.session_mut();
        if view.is_archived() {
            view.notice = view.resume_notice().unwrap_or("Latest messages").into();
        }
        view.follow_latest();
    }

    pub(super) fn load_transcript(&mut self, position: TranscriptPosition) {
        let session = self.current;
        let store = self.session().engine.store.clone();
        let request = self.next_request();
        let tx = self.tx.settled.clone();
        self.set_notice("Loading transcript".into());
        tokio::spawn(async move {
            let result = store.transcript_page(session, position).await;
            let _ = tx.send(Update::Transcript(request, session, position, result));
        });
    }

    pub(super) fn transcript_loaded(
        &mut self,
        position: TranscriptPosition,
        result: Result<Option<TranscriptPage>>,
    ) {
        let view = self.session_mut();
        let notice = match result {
            Ok(Some(page)) => {
                view.show_archive(page);
                "Reading saved messages".into()
            }
            Ok(None) if matches!(position, TranscriptPosition::After(_)) => {
                view.follow_latest();
                "Latest messages".into()
            }
            Ok(None) if matches!(position, TranscriptPosition::Before(_)) => {
                "Start of conversation".into()
            }
            Ok(None) => "The original message is unavailable".into(),
            Err(error) => safe_text(&format!("Could not read transcript · {error:#}")),
        };
        view.notice = view.resume_notice().map(str::to_owned).unwrap_or(notice);
    }
}
