mod branches;
mod browser;
pub(super) mod organization;
mod reopen;
mod timeline;
mod transfer;

use std::{path::PathBuf, sync::Arc};

use alsvith_local::{
    config::ListScope,
    engine::{Engine, Options},
    store::{ForkDraft, SessionHistory, TranscriptPage},
};
use uuid::Uuid;

use super::{Controller, Page, Update, VIEW_LIMIT};
use crate::tui::{
    picker::Kind,
    state::{SaveState, Session},
};
pub(in crate::tui) use transfer::ImportedView;

pub(in crate::tui) struct OpenedSession {
    pub engine: Arc<Engine>,
    pub options: Options,
    pub history: Option<SessionHistory>,
    pub transcript: Option<TranscriptPage>,
    pub preset_problem: Option<String>,
    pub draft: Option<ForkDraft>,
}

impl Controller {
    pub(super) fn new_session(&mut self) {
        let id = Uuid::new_v4();
        let view = self.session();
        if self.insert(Session::new(id, view.engine.clone(), view.options.clone())) {
            self.focus_session(id);
        }
    }

    pub(super) fn request_quit(&mut self) -> bool {
        if self.saving() {
            self.set_notice("Wait for requests to finish saving before exiting".into());
            return false;
        }
        if self.busy() == 0 {
            return true;
        }
        self.open_picker(
            Kind::Tasks {
                children: Default::default(),
                scope: ListScope::Global,
            },
            String::new(),
            None,
            None,
            None,
        );
        self.set_notice("Active runs must finish or be cancelled before exit".into());
        false
    }

    pub(super) fn focus_session(&mut self, id: Uuid) {
        self.current = id;
        self.activity_generation += 1;
        self.submaps.clear();
        self.set_modal(None);
        self.set_page(None);
        self.next_request();
        self.refresh_activity_now();
    }

    pub(super) fn insert(&mut self, view: Session) -> bool {
        if self.sessions.len() >= VIEW_LIMIT {
            let Some(id) = self
                .sessions
                .values()
                .find(|view| {
                    view.id != self.current
                        && view.task.is_none()
                        && matches!(view.queue.save, SaveState::Idle)
                        && !view.has_reviews()
                        && view.editor.text().is_empty()
                        && view.source_paths.is_empty()
                        && view.pictures.is_empty()
                })
                .map(|view| view.id)
            else {
                self.set_notice(
                    "All open sessions have unsent work. Submit or clear a draft first".into(),
                );
                return false;
            };
            self.sessions.remove(&id);
            self.status.forget(id);
        }
        self.sessions.insert(view.id, view);
        true
    }

    pub(super) fn attach(&mut self, path: PathBuf) {
        let session = self.session_mut();
        if session.scope_mismatch() {
            session.notice = "Reopen with the saved scope to attach sources".into();
        } else if session.engine.workspace.is_none() || path.as_os_str().is_empty() {
            session.notice = "Select a workspace before attaching files".into();
        } else if session.source_paths.len() >= 8 {
            session.notice = "Eight attachments are already selected".into();
        } else if !session.source_paths.contains(&path) {
            session.source_paths.push(path);
            session.notice = "Selected source will go to the active model when sent".into();
        }
    }

    pub(super) fn open_source(&mut self) {
        let view = self.session();
        let Some(entry) = view.timeline().selected() else {
            return;
        };
        if let Some(tool) = entry.tool.as_ref() {
            let source = tool.source.as_deref().unwrap_or(&entry.label).to_owned();
            self.set_page(Some(Page::Detail {
                title: source,
                body: entry.text.clone(),
                scroll: 0,
                diff: false,
            }));
            return;
        }
        let source = entry
            .text
            .split('[')
            .skip(1)
            .filter_map(|part| part.split_once(']').map(|(name, _)| name))
            .find(|name| !name.contains("://") && name.contains('.'))
            .map(str::to_owned);
        let Some(source) = source else {
            self.set_notice("This entry has no local source reference".into());
            return;
        };
        let (path, line) = source
            .rsplit_once(':')
            .filter(|(_, line)| line.parse::<usize>().is_ok())
            .unwrap_or((&source, ""));
        let path = PathBuf::from(path);
        let line = line.parse::<usize>().unwrap_or(1);
        let engine = view.engine.clone();
        let tx = self.tx.settled.clone();
        let request = self.next_request();
        tokio::spawn(async move {
            let result = engine.read_source(path).await.map(|body| {
                body.lines()
                    .enumerate()
                    .skip(line.saturating_sub(5))
                    .take(140)
                    .map(|(i, value)| format!("{:>4} {value}", i + 1))
                    .collect::<Vec<_>>()
                    .join("\n")
            });
            let _ = tx.send(Update::Source(request, source, result));
        });
    }
}
