use alsvith_local::store::{TranscriptPage, TranscriptPosition};
use anyhow::Result;

use crate::{safe_text, tui::keys::Focus};

use super::{Controller, Update};

impl Controller {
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
        let config = session.engine.config.clone();
        viewport.scroll(
            session.timeline_mut(),
            &config.settings.ui.presentation,
            direction,
            page,
        );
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
