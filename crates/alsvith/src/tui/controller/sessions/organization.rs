use alsvith_local::session::{SessionEdit, SessionOrganization};
use anyhow::Result;
use crossterm::event::{KeyEvent, KeyEventKind};
use uuid::Uuid;

use crate::{
    safe_text,
    tui::{
        composer::Editor,
        controller::{Controller, Modal, Update, input::edit_key},
        keys,
        view::{OrganizationView, Overlay, organization_fits},
    },
};

pub(in crate::tui::controller) struct OrganizationPage {
    request: u64,
    id: Uuid,
    form: Option<Form>,
    saving: bool,
    notice: Option<String>,
}

struct Form {
    expected: SessionOrganization,
    fields: [Editor; 3],
    selected: usize,
    archived: bool,
}

impl Form {
    fn new(expected: SessionOrganization) -> Self {
        let tags = expected.tags.iter().cloned().collect::<Vec<_>>().join(", ");
        let fields = [
            expected.title.clone().unwrap_or_default(),
            expected.folder.clone().unwrap_or_default(),
            tags,
        ]
        .map(|value| {
            let mut input = Editor::default();
            input.set(value);
            input
        });
        let archived = expected.archived();
        Self {
            expected,
            fields,
            selected: 0,
            archived,
        }
    }

    fn edit(&self) -> SessionEdit {
        let optional = |index: usize| {
            let value = self.fields[index].text().trim();
            (!value.is_empty()).then(|| value.to_owned())
        };
        SessionEdit::Replace {
            title: optional(0),
            folder: optional(1),
            tags: self.fields[2]
                .text()
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect(),
            archived: self.archived,
        }
    }
}

impl OrganizationPage {
    pub(in crate::tui::controller) fn overlay(&self) -> Overlay<'_> {
        if let Some(form) = &self.form {
            return Overlay::Organization(OrganizationView {
                fields: &form.fields,
                selected: form.selected,
                archived: form.archived,
                saving: self.saving,
                notice: self.notice.as_deref(),
            });
        }
        Overlay::Detail {
            title: "Conversation details",
            body: self.notice.as_deref().unwrap_or(if self.saving {
                "Saving conversation details"
            } else {
                "Loading conversation details"
            }),
            scroll: 0,
            dockable: false,
            diff: false,
        }
    }

    pub(in crate::tui::controller) fn paste(&mut self, text: &str) {
        if !self.saving
            && let Some(form) = &mut self.form
            && let Some(editor) = form.fields.get_mut(form.selected)
        {
            editor.insert(text.lines().next().unwrap_or_default());
        }
    }
}

impl Controller {
    pub(in crate::tui::controller) fn open_organization(&mut self, id: Uuid) {
        if !self.can_organize(id) {
            return;
        }
        let store = self.session().engine.store.clone();
        let tx = self.tx.settled.clone();
        let request = self.next_request();
        self.set_modal(Some(Modal::Organization(Box::new(OrganizationPage {
            request,
            id,
            form: None,
            saving: false,
            notice: None,
        }))));
        tokio::spawn(async move {
            let result = store.session_organization(id).await.map(Box::new);
            let _ = tx.send(Update::OrganizationLoaded(request, result));
        });
    }

    pub(in crate::tui::controller) fn edit_current_organization(&mut self, edit: SessionEdit) {
        let id = self.current;
        if !self.can_organize(id) {
            return;
        }
        let request = self.next_request();
        self.set_modal(Some(Modal::Organization(Box::new(OrganizationPage {
            request,
            id,
            form: None,
            saving: true,
            notice: None,
        }))));
        self.write_organization(id, request, None, edit);
    }

    fn can_organize(&mut self, id: Uuid) -> bool {
        if self.sessions.get(&id).is_some_and(|view| !view.opened) {
            self.set_notice("Send the first turn before organizing this conversation".into());
            return false;
        }
        true
    }

    pub(in crate::tui::controller) fn organization_loaded(
        &mut self,
        request: u64,
        result: Result<Box<SessionOrganization>>,
    ) {
        if let Some(Modal::Organization(page)) = &mut self.modal
            && page.request == request
        {
            match result {
                Ok(details) => page.form = Some(Form::new(*details)),
                Err(error) => page.notice = Some(safe_text(&format!("{error:#}"))),
            }
        }
    }

    pub(in crate::tui::controller) fn organization_key(
        &mut self,
        key: KeyEvent,
        width: u16,
        height: u16,
    ) {
        let engine = self.session().engine.clone();
        let bindings = &engine.config.settings.ui.keys;
        let action = keys::chord(key)
            .and_then(|chord| bindings.organization.get(&chord))
            .map(|binding| binding.action().to_owned());
        if action.as_deref() == Some("view.dismiss") {
            self.dismiss_organization();
            return;
        }
        let Some(Modal::Organization(page)) = &mut self.modal else {
            return;
        };
        if page.saving || !organization_fits(width, height) {
            return;
        }
        let Some(form) = &mut page.form else {
            return;
        };
        match action.as_deref() {
            Some("organization.save") if key.kind == KeyEventKind::Press => {
                let (id, request) = (page.id, page.request);
                let edit = form.edit();
                let expected = form.expected.clone();
                page.saving = true;
                page.notice = None;
                self.write_organization(id, request, Some(expected), edit);
            }
            Some("organization.next") => form.selected = (form.selected + 1) % 4,
            Some("organization.previous") => form.selected = (form.selected + 3) % 4,
            Some("organization.toggle_archive") if form.selected == 3 => {
                form.archived = !form.archived
            }
            Some("none") => {}
            _ => {
                if let Some(editor) = form.fields.get_mut(form.selected) {
                    edit_key(
                        editor,
                        key,
                        usize::from(width.min(78).saturating_sub(14)),
                        bindings,
                        false,
                    );
                }
            }
        }
    }

    pub(in crate::tui::controller) fn dismiss_organization(&mut self) -> bool {
        if let Some(Modal::Organization(page)) = &self.modal {
            if !page.saving {
                self.dismiss_modal();
            }
            true
        } else {
            false
        }
    }

    fn write_organization(
        &self,
        id: Uuid,
        request: u64,
        expected: Option<SessionOrganization>,
        edit: SessionEdit,
    ) {
        let store = self.session().engine.store.clone();
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let result = store
                .organize_session(id, expected, edit)
                .await
                .map(Box::new);
            let _ = tx.send(Update::OrganizationSaved(id, request, result));
        });
    }

    pub(in crate::tui::controller) fn organization_saved(
        &mut self,
        id: Uuid,
        request: u64,
        result: Result<Box<SessionOrganization>>,
    ) {
        let matching =
            matches!(&self.modal, Some(Modal::Organization(page)) if page.request == request);
        match result {
            Ok(details) => {
                if let Some(view) = self.sessions.get_mut(&id) {
                    view.archived = details.archived();
                    view.session_state_stale = true;
                    if let Some(title) = details.title {
                        view.name = title;
                    }
                }
                if matching {
                    self.dismiss_modal();
                    self.set_notice("Saved conversation details".into());
                }
                self.refresh_sessions();
                self.fetch_branch_picker();
                self.refresh_activity_now();
            }
            Err(error) if matching => {
                if let Some(Modal::Organization(page)) = &mut self.modal {
                    page.saving = false;
                    page.notice = Some(safe_text(&format!("{error:#}")));
                }
            }
            Err(_) => {}
        }
    }
}
