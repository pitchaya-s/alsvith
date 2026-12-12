use super::{Controller, TerminalAction};
use crate::tui::{entry::Entry, view::TranscriptTarget};

impl Controller {
    pub(crate) fn clipboard_copied(&mut self) {
        let settings = &self
            .session()
            .engine
            .config
            .settings
            .ui
            .presentation
            .clipboard_toast;
        self.clipboard_toast_until = settings
            .enabled
            .then(|| Instant::now() + Duration::from_millis(u64::from(settings.duration_ms)));
    }

    pub(crate) fn expire_clipboard_toast(&mut self) -> bool {
        if self
            .clipboard_toast_until
            .is_some_and(|until| Instant::now() >= until)
        {
            self.clipboard_toast_until = None;
            true
        } else {
            false
        }
    }

    pub(super) fn copy_message(&mut self) {
        match self.copy_source(None).map(str::to_owned) {
            Some(text) => self.terminal_action = Some(TerminalAction::Copy(text)),
            None => self.set_notice("Select a transcript message to copy".into()),
        }
    }

    pub(super) fn copy_at(&mut self, column: u16, row: u16) -> Option<bool> {
        let viewport = self.viewports()?.transcript.as_ref()?;
        let (target, url) = viewport.target_at(column, row)?;
        let text = match url {
            Some(url) => url.to_string(),
            None => self.copy_source(Some(target))?.to_owned(),
        };
        self.terminal_action = Some(TerminalAction::Copy(text));
        Some(false)
    }

    fn copy_source(&self, target: Option<TranscriptTarget>) -> Option<&str> {
        let session = self.session();
        let transcript = session.timeline();
        let source = match target {
            Some(TranscriptTarget::Entry(key)) => copy_entry(transcript.entry(key)?),
            Some(TranscriptTarget::Stream) if !session.is_archived() => &session.stream,
            Some(TranscriptTarget::Stream) => return None,
            None if !session.is_archived() && transcript.tail() && !session.stream.is_empty() => {
                &session.stream
            }
            None => copy_entry(transcript.selected().or_else(|| transcript.last())?),
        };
        (!source.is_empty()).then_some(source)
    }
}

fn copy_entry(entry: &Entry) -> &str {
    entry.edit_diff.as_deref().unwrap_or(&entry.text)
}
use std::time::{Duration, Instant};
