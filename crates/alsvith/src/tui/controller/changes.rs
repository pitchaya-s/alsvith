//! `/diff`: the workspace's uncommitted changes on a page of their own.

use std::path::PathBuf;

use anyhow::Result;
use uuid::Uuid;

use super::{Controller, Page, Update};
use crate::{
    safe_text,
    tui::{diff, entry::Entry},
};

impl Controller {
    /// Collects the workspace's changes for `/diff`.
    pub(super) fn open_diff(&mut self) {
        let engine = self.session().engine.clone();
        let Some(root) = engine.workspace.clone().map(PathBuf::from) else {
            return self.set_notice("Open a workspace to see its changes".into());
        };
        let view = self.current;
        let tx = self.tx.settled.clone();
        self.set_notice("Collecting changes".into());
        tokio::spawn(async move {
            let result = diff::collect(&engine.config.settings.ui.diff, &root).await;
            let _ = tx.send(Update::Diff(view, result));
        });
    }

    pub(super) fn diff_loaded(&mut self, view: Uuid, result: Result<diff::Changes>) {
        if view != self.current {
            return;
        }
        match result {
            Ok(changes) if changes.body.trim().is_empty() => {
                self.set_notice("No changes in the workspace".into());
            }
            Ok(changes) => {
                self.set_notice(String::new());
                self.set_page(Some(Page::Detail {
                    title: changes.title,
                    body: safe_text(&changes.body),
                    scroll: 0,
                    diff: true,
                }));
            }
            Err(error) => {
                // A reason can be longer than the status line, so the transcript keeps it whole.
                let view = self.session_mut();
                view.follow_latest();
                view.timeline_mut().push(Entry::content(
                    "Changes not shown",
                    &safe_text(&format!("{error:#}")),
                    false,
                ));
                self.set_notice("Cannot show changes".into());
            }
        }
    }
}
