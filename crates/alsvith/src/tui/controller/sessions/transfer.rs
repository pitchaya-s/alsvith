use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use alsvith_local::{
    engine::{Engine, Options},
    session::{ImportedSession, SessionBundle},
    store::SessionHistory,
};
use anyhow::Result;
use uuid::Uuid;

use super::{Controller, Session, Update};
use crate::safe_text;

pub(in crate::tui) struct ImportedView {
    receipt: ImportedSession,
    engine: Arc<Engine>,
    options: Options,
    history: Result<SessionHistory>,
}

impl Controller {
    pub(in crate::tui::controller) fn export_session(&mut self, input: &str) {
        if input.is_empty() {
            self.set_notice("Use /export FILE to save conversation text and details".into());
            return;
        }
        let session = self.session();
        if !session.opened {
            self.set_notice("Send the first turn before exporting this conversation".into());
            return;
        }
        let id = session.id;
        let store = session.engine.store.clone();
        let path = bundle_path(session, input);
        let sender = self.tx.settled.clone();
        self.set_notice("Saving conversation bundle".into());
        tokio::spawn(async move {
            let result = async {
                store
                    .session_bundle(id)
                    .await?
                    .write_file(path.clone())
                    .await
            }
            .await;
            let _ = sender.send(Update::SessionExported(id, path, result));
        });
    }

    pub(in crate::tui::controller) fn import_session(&mut self, input: &str) {
        if input.is_empty() {
            self.set_notice("Use /import FILE to open a conversation bundle".into());
            return;
        }
        if !self.settings_ready() {
            return;
        }
        let session = self.session();
        if session.scope_mismatch() || session.preset_problem.is_some() {
            self.set_notice("Select a conversation with active settings before importing".into());
            return;
        }
        let id = session.id;
        let engine = session.engine.clone();
        let options = session.options.clone();
        let path = bundle_path(session, input);
        let sender = self.tx.settled.clone();
        let request = self.next_request();
        self.set_notice("Importing conversation bundle".into());
        tokio::spawn(async move {
            let result = async {
                let receipt = engine
                    .import_session(SessionBundle::read_file(path).await?)
                    .await?;
                let history = engine.browse_session(receipt.session_id).await;
                Ok(Box::new(ImportedView {
                    receipt,
                    engine,
                    options,
                    history,
                }))
            }
            .await;
            let _ = sender.send(Update::SessionImported(id, request, result));
        });
    }

    pub(in crate::tui::controller) fn session_exported(
        &mut self,
        id: Uuid,
        path: PathBuf,
        result: Result<usize>,
    ) {
        let notice = match result {
            Ok(count) => format!(
                "Saved {count} settled {} · {}",
                turn_noun(count),
                path.display()
            ),
            Err(error) => format!("Export failed · {error:#}"),
        };
        self.bundle_notice(id, &notice);
    }

    pub(in crate::tui::controller) fn session_imported(
        &mut self,
        id: Uuid,
        request: u64,
        result: Result<Box<ImportedView>>,
    ) {
        let opened = match result {
            Ok(opened) => *opened,
            Err(error) => {
                self.bundle_notice(id, &format!("Import failed · {error:#}"));
                return;
            }
        };
        let ImportedView {
            receipt,
            engine,
            options,
            history,
        } = opened;
        let destination = receipt.session_id;
        if self.current != id || self.request != request {
            self.bundle_notice(id, &format!("Imported conversation {destination}"));
            return;
        }
        match history {
            Ok(history) => {
                let mut view = Session::new(destination, engine, options);
                view.load(history);
                view.notice = format!("Imported {} {}", receipt.turns, turn_noun(receipt.turns));
                if self.insert(view) {
                    self.focus_session(destination);
                } else {
                    self.set_notice(format!(
                        "Imported conversation {destination}. Open it with /resume"
                    ));
                }
            }
            Err(error) => self.set_notice(safe_text(&format!(
                "Imported conversation {destination}. Open it with /resume · {error:#}"
            ))),
        }
    }

    fn bundle_notice(&mut self, id: Uuid, notice: &str) {
        if let Some(session) = self.sessions.get_mut(&id) {
            session.notice = safe_text(notice);
        } else {
            self.set_notice(safe_text(notice));
        }
    }
}

fn bundle_path(session: &Session, input: &str) -> PathBuf {
    if let Some(path) = input.strip_prefix("~/")
        && let Some(home) = std::env::home_dir()
    {
        return home.join(path);
    }
    session
        .engine
        .workspace
        .as_deref()
        .map_or_else(|| PathBuf::from(input), |root| Path::new(root).join(input))
}

fn turn_noun(count: usize) -> &'static str {
    if count == 1 { "turn" } else { "turns" }
}
