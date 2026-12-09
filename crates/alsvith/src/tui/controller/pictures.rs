//! Pasting the picture on the clipboard as an attachment to the next message.

use alsvith_local::session::Picture;
use anyhow::Result;
use uuid::Uuid;

use super::{Controller, Update};
use crate::{safe_text, tui::pictures};

/// Files and pictures one message can carry.
const MAX_ATTACHMENTS: usize = 8;

impl Controller {
    pub(super) fn paste_picture(&mut self) {
        let id = self.current;
        let tx = self.tx.settled.clone();
        let view = self.session_mut();
        if view.scope_mismatch() {
            view.notice = "Reopen with the saved scope to attach pictures".into();
            return;
        }
        if view.source_paths.len() + view.pictures.len() >= MAX_ATTACHMENTS {
            view.notice = "Eight attachments are already selected".into();
            return;
        }
        if !view.engine.model.accepts_images() {
            view.notice = safe_text(&format!(
                "The model {} does not take pictures",
                view.engine.model.model_name()
            ));
            return;
        }
        let commands = view
            .engine
            .config
            .settings
            .ui
            .paste
            .picture_commands
            .clone();
        view.notice = "Reading the clipboard".into();
        tokio::spawn(async move {
            let result = pictures::read(&commands).await;
            let _ = tx.send(Update::Picture(id, result));
        });
    }

    /// Attaches a picture read from the clipboard. Returns whether the shown session changed.
    pub(super) fn picture_pasted(&mut self, id: Uuid, result: Result<Vec<u8>>) -> bool {
        let Some(view) = self.sessions.get_mut(&id) else {
            return false;
        };
        let number = (view.pictures.len() + 1).to_string();
        let name = view
            .engine
            .config
            .settings
            .ui
            .paste
            .picture_name
            .replace("{number}", &number);
        view.notice = match result.and_then(|data| Picture::from_file(name, &data)) {
            Ok(_) if view.source_paths.len() + view.pictures.len() >= MAX_ATTACHMENTS => {
                "Eight attachments are already selected".into()
            }
            Ok(picture) => {
                let notice = format!(
                    "Attached {}. It goes to the model with your next message",
                    picture.name
                );
                view.pictures.push(picture);
                safe_text(&notice)
            }
            Err(error) => safe_text(&format!("{error:#}")),
        };
        id == self.current
    }
}
